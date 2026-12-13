//! 1:1 Rust port of CC `services/api/claude.ts`.
//!
//! Maps to: CC services/api/claude.ts:1-3420
//!
//! This module contains the Claude API interaction layer for CometixCode:
//! - Extra body parameter assembly from env vars and beta headers
//! - Prompt caching configuration and cache control
//! - Message conversion (UserMessage/AssistantMessage -> API MessageParam)
//! - Usage tracking and accumulation across turns
//! - API key verification
//! - Streaming and non-streaming query wrappers
//! - System prompt block construction
//! - Convenience query wrappers (queryHaiku, queryWithModel)
//!
//! API connectivity follows the same config/env path as Claude Code: direct
//! Anthropic settings are read from the environment or explicit `--settings`.

use crate::constants::api_limits::API_MAX_MEDIA_PER_REQUEST;
use crate::types::message::{StreamEvent, SystemApiErrorMessage};
use crate::types::tools::Tool;
use crate::utils::betas::{
    ADVISOR_BETA_HEADER, CONTEXT_MANAGEMENT_BETA_HEADER, EFFORT_BETA_HEADER,
    PROMPT_CACHING_SCOPE_BETA_HEADER, REDACT_THINKING_BETA_HEADER, STRUCTURED_OUTPUTS_BETA_HEADER,
    TASK_BUDGETS_BETA_HEADER, get_bedrock_extra_body_params_betas, get_merged_betas,
    get_model_betas, get_tool_search_beta_header, model_supports_structured_outputs,
    should_include_first_party_only_betas, should_use_global_cache_scope,
};
use crate::utils::content_array::insert_block_after_tool_results;
use crate::utils::context::{CAPPED_DEFAULT_MAX_TOKENS, get_model_max_output_tokens};
use crate::utils::effort::{EffortValue, model_supports_effort, resolve_applied_effort};
use crate::utils::model::model::{
    get_default_opus_model, get_default_sonnet_model, get_main_loop_model, get_small_fast_model,
    normalize_model_string_for_api,
};
use crate::utils::process_env::JsTruthy;
use crate::utils::thinking::{
    ThinkingConfig, model_supports_adaptive_thinking, model_supports_thinking,
    production_thinking_config_from_env_and_settings,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Stub types for modules not yet ported
// ---------------------------------------------------------------------------

/// Serialized query source string from `constants/query_source.rs`.
type ApiQuerySource = crate::constants::query_source::QuerySourceString;

/// Maps to: CC `services/api/claude.ts` `import type { CacheScope } from '../../utils/api.js'`.
pub use crate::utils::api::CacheScope;

/// Stub for CC `SystemPrompt` (utils/systemPromptType.ts).
/// In CC this is `string[]`.
/// TODO: Port from CC utils/systemPromptType.ts
pub type SystemPrompt = Vec<String>;

/// Maps to: CC `AgentDefinition` (tools/AgentTool/loadAgentsDir.ts), imported
/// by `services/api/claude.ts` for `Options.agents`. The real definition owner
/// is `tools::agent_tool::load_agents_dir`; this alias replaces the old
/// name-only stub now that `toolToAPISchema` forwards the agents into
/// `Tool.prompt(options)` (claude.ts:1240 → api.ts:174).
pub type AgentDefinition = crate::tools::agent_tool::load_agents_dir::AgentDefinition;

/// Stub for CC `Notification` (context/notifications.ts).
/// TODO: Port from CC context/notifications.ts
#[derive(Debug, Clone)]
pub struct Notification {
    pub message: String,
}

/// Stub for CC `ToolPermissionContext` (Tool.ts).
/// TODO: Port from CC Tool.ts
#[derive(Debug, Clone, Default)]
pub struct ToolPermissionContext {
    pub mode: String,
}

/// Maps to CC `Tool.ts` `QueryChainTracking`.
pub type QueryChainTracking = crate::tool::QueryChainTracking;

/// Stub for CC `BetaToolUnion` (SDK type).
/// TODO: Use anthropic_sdk::ToolUnion when wired
pub type BetaToolUnion = serde_json::Value;

/// Stub for CC `BetaToolChoiceAuto | BetaToolChoiceTool` (SDK types).
/// TODO: Use anthropic_sdk::ToolChoice when wired
pub type ToolChoice = serde_json::Value;

/// Stub for CC `BetaJSONOutputFormat` (SDK type).
/// TODO: Use anthropic_sdk output format type when wired
pub type JsonOutputFormat = serde_json::Value;

/// Stub for CC `BetaOutputConfig` (SDK type).
/// TODO: Use anthropic_sdk output config type when wired
pub type OutputConfig = serde_json::Map<String, JsonValue>;

// Re-use the project's existing message types
use crate::types::ids::AgentId;
use crate::types::message::{AssistantMessage, Message, UserMessage};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3354
/// Non-streaming requests have a 10min max per the docs.
/// The SDK's 21333-token cap is derived from 10min x 128k tokens/hour, but we
/// bypass it by setting a client-level timeout, so we can cap higher.
pub const MAX_NON_STREAMING_TOKENS: u32 = 64_000;

// Beta header constants are sourced from `utils/betas.rs`, which maps to
// CC `constants/betas.ts` / `utils/betas.ts`.

// CC `claude.ts:238-245` takes these from `./logging.js`.
use super::logging::NonNullableUsage;
use crate::entrypoints::sdk::sdk_utility_types::{CacheCreation, ServerToolUse};

// ---------------------------------------------------------------------------
// Stream event types
// ---------------------------------------------------------------------------

/// Renderable items accumulated from Anthropic streaming content blocks.
///
/// This is intentionally still below the tool-execution layer: it records what
/// the model requested, but does not run tools or write sessions.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeStreamItem {
    /// A text delta's preview, or a stopped text block with the keys it
    /// came with.
    Text(crate::types::message::TextBlockParam),
    /// A thinking delta's preview (`signature: ""`, no other keys), or a
    /// stopped thinking block with the keys it came with and the signature
    /// its `signature_delta`s set (CC `services/api/claude.ts`).
    Thinking(crate::types::message::ThinkingBlockParam),
    RedactedThinking(String),
    ToolUse {
        id: String,
        name: String,
        input: JsonValue,
        is_server: bool,
    },
    WebSearchToolResult {
        tool_use_id: String,
        content: JsonValue,
    },
    /// Maps to: CC `AdvisorToolResultBlock` (`utils/advisor.ts:16-32`), kept
    /// by `content_block_start`'s `default` arm (`claude.ts:2041-2048`).
    Advisor {
        tool_use_id: String,
        content: crate::types::message::AdvisorResult,
    },
    /// A stopped block CC keeps as it came (`claude.ts:2037-2050`).
    Raw(JsonValue),
}

// ---------------------------------------------------------------------------
// Cache control
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:358-374 cache-control object shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub cache_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<CacheScope>,
}

/// Maps to: CC services/api/claude.ts:358-374 `getCacheControl({scope, querySource})`.
///
/// `scope` is only emitted when it is `global` (`...(scope === 'global' && { scope })`);
/// `org` is the API default and stays off the wire.
///
/// @cometix offset: first-party `ttl: "1h"` is gated by `PromptCache1hConfig`.
/// The query-source allowlist is settings.json `promptCache1h.allowlist`.
/// Vertex / Foundry / Bedrock keep `should1hCacheTTL`.
pub fn get_cache_control(scope: Option<CacheScope>, query_source: Option<&str>) -> CacheControl {
    CacheControl {
        cache_type: "ephemeral".to_string(),
        ttl: should_1h_cache_ttl(query_source).then(|| "1h".to_string()),
        scope: (scope == Some(CacheScope::Global)).then_some(CacheScope::Global),
    }
}

fn should_1h_cache_ttl(query_source: Option<&str>) -> bool {
    // Maps to CC `services/api/claude.ts:393-434` `should1hCacheTTL(...)`.
    let provider = crate::utils::model::providers::get_api_provider();
    let bedrock_opt_in = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("ENABLE_PROMPT_CACHING_1H_BEDROCK").as_deref(),
    );
    should_1h_cache_ttl_with_inputs(
        provider,
        bedrock_opt_in,
        prompt_cache_1h_user_eligible(),
        &prompt_cache_1h_allowlist(),
        query_source,
        crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::PromptCache1hConfig,
        ),
    )
}

/// Maps to CC `should1hCacheTTL` eligibility:
/// `USER_TYPE === 'ant' || (isClaudeAISubscriber() && !currentLimits.isUsingOverage)`.
fn prompt_cache_1h_user_eligible() -> bool {
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Api,
    ) {
        return true;
    }
    crate::utils::auth::is_claude_ai_subscriber()
        && !crate::services::claude_ai_limits::current_limits().is_using_overage
}

/// Maps to CC `getFeatureValue_CACHED_MAY_BE_STALE('tengu_prompt_cache_1h_config', {})`
/// then `config.allowlist ?? []`.
///
/// @cometix offset: GrowthBook is not ported; the same `{ allowlist }` payload
/// is read from settings.json via `get_prompt_cache_1h_allowlist`.
fn prompt_cache_1h_allowlist() -> Vec<String> {
    // @cometix offset: official reads GrowthBook `tengu_prompt_cache_1h_config`.
    // Users set the same `{ allowlist }` payload in settings.json.
    crate::utils::settings::get_prompt_cache_1h_allowlist()
}

fn prompt_cache_1h_allowlist_matches(allowlist: &[String], query_source: &str) -> bool {
    allowlist.iter().any(|pattern| {
        if let Some(prefix) = pattern.strip_suffix('*') {
            query_source.starts_with(prefix)
        } else {
            query_source == pattern
        }
    })
}

fn should_1h_cache_ttl_with_inputs(
    provider: crate::utils::model::providers::ApiProvider,
    bedrock_opt_in: bool,
    user_eligible: bool,
    allowlist: &[String],
    query_source: Option<&str>,
    first_party_config_enabled: bool,
) -> bool {
    use crate::utils::model::providers::ApiProvider;

    // Official: Bedrock users opt in via env and skip GrowthBook.
    if provider == ApiProvider::Bedrock && bedrock_opt_in {
        return true;
    }

    if provider != ApiProvider::FirstParty {
        // Official remaining path for Vertex / Foundry / Bedrock-without-opt-in:
        // eligible user + `tengu_prompt_cache_1h_config.allowlist` match.
        if !user_eligible {
            return false;
        }
        let Some(query_source) = query_source else {
            return false;
        };
        return prompt_cache_1h_allowlist_matches(allowlist, query_source);
    }

    // @cometix offset: first-party uses `PromptCache1hConfig` as the final
    // control. An empty settings allowlist means "any querySource"; a
    // non-empty list uses the official prefix-match rules.
    if !first_party_config_enabled {
        return false;
    }
    let Some(query_source) = query_source else {
        return false;
    };
    if allowlist.is_empty() {
        return true;
    }
    prompt_cache_1h_allowlist_matches(allowlist, query_source)
}

// ---------------------------------------------------------------------------
// Task budget param
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:473-477
/// API-side token budget awareness for the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskBudgetParam {
    #[serde(rename = "type")]
    pub budget_type: String,
    pub total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
}

// ---------------------------------------------------------------------------
// Options type
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:676-707
/// Options struct for query model calls. Callbacks are represented as trait
/// objects or closures where CC uses function references.
#[derive(Debug, Clone)]
pub struct Options {
    pub model: String,
    pub is_non_interactive_session: bool,
    pub query_source: ApiQuerySource,
    pub agents: Vec<AgentDefinition>,
    pub has_append_system_prompt: bool,

    // Optional fields
    pub tool_choice: Option<ToolChoice>,
    pub extra_tool_schemas: Option<Vec<BetaToolUnion>>,
    pub max_output_tokens_override: Option<u32>,
    pub fallback_model: Option<String>,
    pub enable_prompt_caching: Option<bool>,
    pub skip_cache_write: Option<bool>,
    pub temperature_override: Option<f64>,
    pub effort_value: Option<EffortValue>,
    /// Maps to: CC `services/api/claude.ts:694` `mcpTools: Tools`.
    ///
    /// **Write-only, exactly as in CC.** The only producer is `query.ts:689`
    /// (`mcpTools: appState.mcp.tools`) plus the `mcpTools: []` literals at the
    /// text-only call sites; CC has no reader anywhere:
    ///
    /// ```text
    /// ast-grep --lang ts  -p 'options.mcpTools' src/  -> 0
    /// ast-grep --lang tsx -p 'options.mcpTools' src/  -> 0
    /// ast-grep --lang ts  -p 'options.hasPendingMcpServers' \
    ///     src/services/api/claude.ts -> claude.ts:1142   (control: form works)
    /// ```
    ///
    /// The value is `appState.mcp.tools` RAW — it has NOT been through
    /// `assembleToolPool`'s deny filter (`tools.ts:352`). Reading it back and
    /// chaining it onto the `tools` parameter re-opens the `mcp__server` deny
    /// bypass *and* puts a second copy of every MCP tool on the wire. Every
    /// request-side tool list must come from the `tools` parameter, which is
    /// already the assembled, deny-filtered pool.
    pub mcp_tools: Vec<Tool>,
    pub has_pending_mcp_servers: Option<bool>,
    pub query_tracking: Option<QueryChainTracking>,
    pub agent_id: Option<AgentId>,
    pub output_format: Option<JsonOutputFormat>,
    pub fast_mode: Option<bool>,
    pub advisor_model: Option<String>,
    pub allowed_agent_types: Option<Vec<String>>,
    /// Maps to: CC `services/api/claude.ts:677`
    /// `getToolPermissionContext: () => Promise<ToolPermissionContext>` — a
    /// REQUIRED member of CC's Options, consumed only by `toolToAPISchema`
    /// (`claude.ts:1238` → `api.ts:172`) to feed `Tool.prompt(options)`.
    ///
    /// Carried as a resolved snapshot, not a factory: CC's member is async
    /// only because its one producer is an async `getAppState()` read
    /// (`query.ts:666-669`); every Rust producer resolves synchronously at
    /// request build, and on the actor path there is no await between the
    /// snapshot and its use inside `build_sdk_message_create_plan` (a sync
    /// `fn`), so the evaluation position is preserved. `None` (the
    /// `Options::new` default kept for the text-only/no-tools call sites)
    /// projects to the empty permission context at the serialization site.
    pub tool_permission_context: Option<crate::tool::ToolPermissionContext>,
    pub task_budget: Option<TaskBudget>,
    /// Maps to CC cached microcompact `useCachedMC` request assembly gate.
    pub cached_mc_enabled: bool,
    /// Maps to CC `newCacheEdits` consumed from microCompact before SDK params.
    pub cached_mc_new_cache_edits: Option<CachedMcEditsBlock>,
    /// Maps to CC `pinnedEdits` re-sent at their original user message index.
    pub cached_mc_pinned_edits: Vec<CachedMcPinnedEdit>,
    /// Maps to CC `toolUseContext.abortController.signal` passed into
    /// `queryModelWithStreaming` / `withRetry` / fetch `RequestOptions.signal`.
    /// When aborted (Esc / user-cancel), in-flight HTTP and retry sleeps stop.
    pub abort_signal: Option<anthropic_sdk::AbortSignal>,
}

/// Maps to: CC services/api/claude.ts:701-706
/// API-side task budget configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBudget {
    pub total: u64,
    pub remaining: Option<u64>,
}

// ---------------------------------------------------------------------------
// MessageParam for API
// ---------------------------------------------------------------------------

/// Maps to: CC `BetaMessageParam` (SDK type alias for API message shape).
/// Serializable message parameter sent to the Anthropic API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageParam {
    pub role: String,
    pub content: MessageContent,
}

/// Content of a MessageParam: either a plain string or array of content blocks.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Blocks(Vec<serde_json::Value>),
}

/// Maps to: CC `services/api/claude.ts` `CachedMCEditsBlock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedMcEditsBlock {
    #[serde(rename = "type")]
    pub block_type: String,
    pub edits: Vec<CachedMcEdit>,
}

impl CachedMcEditsBlock {
    pub fn delete_refs(refs: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            block_type: "cache_edits".to_string(),
            edits: refs
                .into_iter()
                .map(|reference| CachedMcEdit {
                    edit_type: "delete".to_string(),
                    cache_reference: reference.into(),
                })
                .collect(),
        }
    }
}

/// Maps to: CC `CachedMCEditsBlock.edits[number]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedMcEdit {
    #[serde(rename = "type")]
    pub edit_type: String,
    pub cache_reference: String,
}

/// Maps to: CC `services/api/claude.ts` `CachedMCPinnedEdits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedMcPinnedEdit {
    pub user_message_index: usize,
    pub block: CachedMcEditsBlock,
}

/// Maps to: CC `TextBlockParam` (SDK type).
/// A text block in the system prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextBlockParam {
    #[serde(rename = "type")]
    pub block_type: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

// ---------------------------------------------------------------------------
// API metadata
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:503-528 request metadata object shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiMetadata {
    pub user_id: String,
}

// ---------------------------------------------------------------------------
// getExtraBodyParams
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:272-331
///
/// Assemble the extra body parameters for the API request, based on the
/// CLAUDE_CODE_EXTRA_BODY environment variable if present and on any beta
/// headers (primarily for Bedrock requests).
pub fn get_extra_body_params(
    beta_headers: Option<&[String]>,
) -> serde_json::Map<String, JsonValue> {
    let mut result = serde_json::Map::new();

    // Parse user's extra body parameters first
    if let Some(extra_body_str) = crate::utils::process_env::var("CLAUDE_CODE_EXTRA_BODY").truthy()
    {
        match crate::utils::json::safe_parse_json(Some(&extra_body_str), true).as_ref() {
            JsonValue::Object(obj) => {
                // Clone before mutation to avoid poisoning the shared parse cache.
                result = obj.clone();
            }
            _ => {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!(
                        "CLAUDE_CODE_EXTRA_BODY env var must be a JSON object, but was given {extra_body_str}"
                    ),
                    crate::utils::debug::DebugLogLevel::Error,
                );
            }
        }
    }

    // NOTE: Anti-distillation feature gated on ANTI_DISTILLATION_CC is skipped
    // (first-party internal feature). See CC claude.ts:301-313.

    // Handle beta headers if provided
    if let Some(headers) = beta_headers {
        if !headers.is_empty() {
            if let Some(JsonValue::Array(existing)) = result.get("anthropic_beta") {
                // Add to existing array, avoiding duplicates
                let existing_strs: Vec<String> = existing
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect();
                let mut merged = existing.clone();
                for h in headers {
                    if !existing_strs.contains(h) {
                        merged.push(JsonValue::String(h.clone()));
                    }
                }
                result.insert("anthropic_beta".to_string(), JsonValue::Array(merged));
            } else {
                // Create new array with the beta headers
                let arr: Vec<JsonValue> = headers
                    .iter()
                    .map(|h| JsonValue::String(h.clone()))
                    .collect();
                result.insert("anthropic_beta".to_string(), JsonValue::Array(arr));
            }
        }
    }

    result
}

// ---------------------------------------------------------------------------
// getPromptCachingEnabled
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:333-356
///
/// Returns whether prompt caching is enabled for the given model.
/// Respects DISABLE_PROMPT_CACHING, DISABLE_PROMPT_CACHING_HAIKU,
/// DISABLE_PROMPT_CACHING_SONNET, and DISABLE_PROMPT_CACHING_OPUS env vars.
pub fn get_prompt_caching_enabled(model: &str) -> bool {
    // Global disable takes precedence
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_PROMPT_CACHING").as_deref(),
    ) {
        return false;
    }

    // Check if we should disable for small/fast model
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_PROMPT_CACHING_HAIKU").as_deref(),
    ) {
        let small_fast_model = get_small_fast_model();
        if model == small_fast_model {
            return false;
        }
    }

    // Check if we should disable for default Sonnet
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_PROMPT_CACHING_SONNET").as_deref(),
    ) {
        let default_sonnet = get_default_sonnet_model();
        if model == default_sonnet {
            return false;
        }
    }

    // Check if we should disable for default Opus
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_PROMPT_CACHING_OPUS").as_deref(),
    ) {
        let default_opus = get_default_opus_model();
        if model == default_opus {
            return false;
        }
    }

    true
}

// ---------------------------------------------------------------------------
// getCacheControl (already defined above)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// configureEffortParams
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:440-466
///
/// Configure effort parameters for API request.
/// Mutates the output config and betas in-place.
pub fn configure_effort_params(
    effort_value: Option<&EffortValue>,
    output_config: &mut OutputConfig,
    extra_body_params: &mut serde_json::Map<String, JsonValue>,
    betas: &mut Vec<String>,
    model: &str,
) {
    if !model_supports_effort(model) || output_config.contains_key("effort") {
        return;
    }

    match effort_value {
        None => {
            betas.push(EFFORT_BETA_HEADER.to_string());
        }
        Some(EffortValue::Named(level)) => {
            output_config.insert("effort".to_string(), JsonValue::String(level.clone()));
            betas.push(EFFORT_BETA_HEADER.to_string());
        }
        Some(EffortValue::Numeric(value)) => {
            // Numeric effort override - ant-only (uses anthropic_internal)
            if crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Api,
            ) {
                let existing = extra_body_params
                    .get("anthropic_internal")
                    .cloned()
                    .unwrap_or(JsonValue::Object(serde_json::Map::new()));
                if let JsonValue::Object(mut internal) = existing {
                    internal.insert(
                        "effort_override".to_string(),
                        JsonValue::Number(serde_json::Number::from(*value)),
                    );
                    extra_body_params.insert(
                        "anthropic_internal".to_string(),
                        JsonValue::Object(internal),
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// configureTaskBudgetParams
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:479-501
///
/// Configure task budget parameters for API request.
/// Mutates the output config and betas in-place.
pub fn configure_task_budget_params(
    task_budget: Option<&TaskBudget>,
    output_config: &mut serde_json::Map<String, JsonValue>,
    betas: &mut Vec<String>,
) {
    let budget = match task_budget {
        Some(b) => b,
        None => return,
    };

    if output_config.contains_key("task_budget") || !should_include_first_party_only_betas() {
        return;
    }

    let mut task_budget_obj = serde_json::Map::new();
    task_budget_obj.insert("type".to_string(), JsonValue::String("tokens".to_string()));
    task_budget_obj.insert(
        "total".to_string(),
        JsonValue::Number(serde_json::Number::from(budget.total)),
    );
    if let Some(remaining) = budget.remaining {
        task_budget_obj.insert(
            "remaining".to_string(),
            JsonValue::Number(serde_json::Number::from(remaining)),
        );
    }

    output_config.insert(
        "task_budget".to_string(),
        JsonValue::Object(task_budget_obj),
    );

    if !betas.contains(&TASK_BUDGETS_BETA_HEADER.to_string()) {
        betas.push(TASK_BUDGETS_BETA_HEADER.to_string());
    }
}

// ---------------------------------------------------------------------------
// getAPIMetadata
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:503-528 `getAPIMetadata()`.
///
/// Assembles metadata JSON for API request. Returns an ApiMetadata struct
/// containing the user_id field (itself a JSON-encoded string of device_id,
/// account_uuid, and session_id). `device_id` is `getOrCreateUserID()`
/// (`utils/config.rs`) and `account_uuid` is `getOauthAccountInfo()?.accountUuid ?? ''`
/// (`utils/auth.rs`), exactly the two sources CC reads.
pub fn get_api_metadata() -> ApiMetadata {
    let mut extra = serde_json::Map::new();

    // Parse CLAUDE_CODE_EXTRA_METADATA env var
    if let Some(extra_str) = crate::utils::process_env::var("CLAUDE_CODE_EXTRA_METADATA").truthy() {
        match crate::utils::json::safe_parse_json(Some(&extra_str), false).as_ref() {
            JsonValue::Object(obj) => {
                extra = obj.clone();
            }
            _ => {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!(
                        "CLAUDE_CODE_EXTRA_METADATA env var must be a JSON object, but was given {extra_str}"
                    ),
                    crate::utils::debug::DebugLogLevel::Error,
                );
            }
        }
    }

    // Maps to CC `claude.ts:519-526`: the persisted `getOrCreateUserID()`
    // (`~/.claude.json` `userID`) is the stable per-install device id — never a
    // per-request random value, which gateways keyed on `user_id` would treat
    // as a new user on every call.
    extra.insert(
        "device_id".to_string(),
        JsonValue::String(crate::utils::config::get_or_create_user_id()),
    );
    // Only include OAuth account UUID when actively using OAuth authentication
    extra.insert(
        "account_uuid".to_string(),
        JsonValue::String(
            crate::utils::auth::get_oauth_account_info()
                .and_then(|account| account.account_uuid)
                .unwrap_or_default(),
        ),
    );
    extra.insert(
        "session_id".to_string(),
        JsonValue::String(crate::bootstrap::state::get_session_id()),
    );

    let user_id =
        serde_json::to_string(&JsonValue::Object(extra)).unwrap_or_else(|_| "{}".to_string());

    ApiMetadata { user_id }
}

// ---------------------------------------------------------------------------
// verifyApiKey
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:530-586
///
/// Verifies an API key by making a minimal messages.create call.
/// Returns true if the key is valid, false if authentication fails.
/// Errors on other failures.
///
pub async fn verify_api_key(
    api_key: &str,
    is_non_interactive_session: bool,
) -> anyhow::Result<bool> {
    // Skip API verification if running in print mode
    if is_non_interactive_session {
        return Ok(true);
    }

    // TODO: Implement real API key verification using anthropic_sdk::Anthropic.
    // The CC implementation creates a minimal messages.create call with
    // model=getSmallFastModel(), max_tokens=1, messages=[{role:'user', content:'test'}].
    // See CC services/api/claude.ts:530-586 for full retry and error handling.
    let _ = api_key;
    let _model = get_small_fast_model();
    let _betas = get_model_betas(&_model);

    Err(anyhow::anyhow!(
        "verifyApiKey stubbed: real implementation pending anthropic-sdk-rs wiring"
    ))
}

// ---------------------------------------------------------------------------
// userMessageToMessageParam
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:588-631
///
/// Converts an internal UserMessage to an API MessageParam with optional
/// cache_control on the last content block.
fn tool_result_api_content(result: &crate::types::message::ToolResult) -> serde_json::Value {
    if result.content_blocks.is_empty() {
        serde_json::Value::String(result.content.clone())
    } else {
        serde_json::to_value(&result.content_blocks)
            .unwrap_or_else(|_| serde_json::Value::String(result.content.clone()))
    }
}

pub fn user_message_to_message_param(
    message: &UserMessage,
    add_cache: bool,
    enable_prompt_caching: bool,
    query_source: Option<&str>,
) -> MessageParam {
    use crate::types::message::UserContent;

    if add_cache {
        let blocks: Vec<serde_json::Value> = message
            .content
            .iter()
            .enumerate()
            .map(|(i, content)| {
                // `{..._}` (`claude.ts:612`): the block as held; the last
                // one's `cache_control` below replaces any it came with, in
                // place, as the spread's later key does.
                let mut block = match content {
                    UserContent::Text(text) | UserContent::MetaText(text) => text.to_block(),
                    UserContent::RawImage { block, .. } | UserContent::RawBlock { block, .. } => {
                        block.clone()
                    }
                    UserContent::Image { media_type, data }
                    | UserContent::MetaImage { media_type, data } => {
                        serde_json::json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data,
                            }
                        })
                    }
                    UserContent::Document { media_type, data }
                    | UserContent::MetaDocument { media_type, data } => {
                        serde_json::json!({
                            "type": "document",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data,
                            }
                        })
                    }
                    UserContent::ToolResult(result) => {
                        let content = tool_result_api_content(result);
                        serde_json::json!({
                            "type": "tool_result",
                            "tool_use_id": result.tool_use_id.0,
                            "content": content,
                            "is_error": result.is_error,
                        })
                    }
                };

                // Add cache_control to the last block
                if i == message.content.len() - 1 && enable_prompt_caching {
                    if let Some(obj) = block.as_object_mut() {
                        let cc = get_cache_control(None, query_source);
                        obj.insert(
                            "cache_control".to_string(),
                            serde_json::to_value(&cc).unwrap_or_default(),
                        );
                    }
                }

                block
            })
            .collect();

        return MessageParam {
            role: "user".to_string(),
            content: MessageContent::Blocks(blocks),
        };
    }

    // Non-cached path: clone content blocks to prevent in-place mutation
    let blocks: Vec<serde_json::Value> = message
        .content
        .iter()
        // `[...content]` (`claude.ts:625-629`): each block as held.
        .map(|content| match content {
            UserContent::Text(text) | UserContent::MetaText(text) => text.to_block(),
            UserContent::RawImage { block, .. } | UserContent::RawBlock { block, .. } => {
                block.clone()
            }
            UserContent::Image { media_type, data }
            | UserContent::MetaImage { media_type, data } => {
                serde_json::json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": data,
                    }
                })
            }
            UserContent::Document { media_type, data }
            | UserContent::MetaDocument { media_type, data } => {
                serde_json::json!({
                    "type": "document",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": data,
                    }
                })
            }
            UserContent::ToolResult(result) => {
                let content = tool_result_api_content(result);
                serde_json::json!({
                    "type": "tool_result",
                    "tool_use_id": result.tool_use_id.0,
                    "content": content,
                    "is_error": result.is_error,
                })
            }
        })
        .collect();

    MessageParam {
        role: "user".to_string(),
        content: MessageContent::Blocks(blocks),
    }
}

// ---------------------------------------------------------------------------
// assistantMessageToMessageParam
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:633-674
///
/// Converts an internal AssistantMessage to an API MessageParam with optional
/// cache_control on the last eligible content block (excluding thinking and
/// redacted_thinking blocks).
pub fn assistant_message_to_message_param(
    message: &AssistantMessage,
    add_cache: bool,
    enable_prompt_caching: bool,
    query_source: Option<&str>,
) -> MessageParam {
    use crate::types::message::AssistantContent;

    // `MessageIdentity` is the Rust carrier for CC's assistant envelope, not
    // an Anthropic content block. Filter it before cache-breakpoint indexing
    // so adding identity cannot change request bytes or cache placement.
    let api_content = message
        .content
        .iter()
        .filter(|content| !matches!(content, AssistantContent::MessageIdentity(_)))
        .collect::<Vec<_>>();
    let blocks: Vec<serde_json::Value> = api_content
        .iter()
        .enumerate()
        .map(|(i, content)| {
            let mut block = match *content {
                // CC sends the block back as it came (`utils/messages.ts:2241`).
                AssistantContent::Text(text) => text.to_block(),
                // Maps to CC `assistantMessageToMessageParam`: the whole
                // thinking block, its `signature` (empty after a stream's
                // start, `null` or left out in a whole one) as it holds it.
                AssistantContent::Thinking(thinking) => thinking.to_block(),
                AssistantContent::RedactedThinking { data } => {
                    serde_json::json!({
                        "type": "redacted_thinking",
                        "data": data,
                    })
                }
                AssistantContent::ToolUse(tool_use) => {
                    serde_json::json!({
                        "type": "tool_use",
                        "id": tool_use.id.0,
                        "name": tool_use.name,
                        "input": tool_use.input,
                    })
                }
                AssistantContent::ServerToolUse(tool_use) => {
                    serde_json::json!({
                        "type": "server_tool_use",
                        "id": tool_use.id.0,
                        "name": tool_use.name,
                        "input": tool_use.input,
                    })
                }
                AssistantContent::WebSearchToolResult {
                    tool_use_id,
                    content,
                } => {
                    serde_json::json!({
                        "type": "web_search_tool_result",
                        "tool_use_id": tool_use_id.0,
                        "content": content,
                    })
                }
                // CC has two paths (claude.ts:1303-1306): without the advisor
                // beta header `stripAdvisorBlocks` has removed these, and with
                // it they reach the API unchanged.
                AssistantContent::Advisor {
                    tool_use_id,
                    content: adv_content,
                } => serde_json::json!({
                    "type": "advisor_tool_result",
                    "tool_use_id": tool_use_id.0,
                    "content": adv_content,
                }),
                // CC sends the block it kept back as it came.
                AssistantContent::Raw(block) => block.clone(),
                AssistantContent::MessageIdentity(_) => {
                    unreachable!("assistant envelope identity was filtered before API projection")
                }
            };

            // Add cache_control to the last eligible block
            // (not thinking or redacted_thinking)
            if add_cache
                && i == api_content.len() - 1
                && enable_prompt_caching
                && !matches!(
                    content,
                    AssistantContent::Thinking { .. } | AssistantContent::RedactedThinking { .. }
                )
            {
                if let Some(obj) = block.as_object_mut() {
                    let cc = get_cache_control(None, query_source);
                    obj.insert(
                        "cache_control".to_string(),
                        serde_json::to_value(&cc).unwrap_or_default(),
                    );
                }
            }

            block
        })
        .collect();

    MessageParam {
        role: "assistant".to_string(),
        content: MessageContent::Blocks(blocks),
    }
}

// ---------------------------------------------------------------------------
// stripExcessMediaItems
// ---------------------------------------------------------------------------

/// Maps to: CC `services/api/claude.ts` `stripExcessMediaItems(...)` for
/// Rust's current typed-message subset.
///
/// Ensures messages contain at most `limit` media items and strips the oldest
/// first to preserve recent context. Cometix typed messages currently expose
/// user images directly; document/media blocks nested inside raw SDK params are
/// handled by `strip_excess_media_items_typed(...)` below.
pub fn strip_excess_media_items(messages: &[(Message,)], limit: usize) -> Vec<Message> {
    let media_count = messages
        .iter()
        .map(|(message,)| count_typed_message_media(message))
        .sum::<usize>();
    if media_count <= limit {
        return messages.iter().map(|(message,)| message.clone()).collect();
    }

    let mut to_remove = media_count - limit;
    messages
        .iter()
        .map(|(message,)| strip_typed_message_media(message.clone(), &mut to_remove))
        .collect()
}

fn count_typed_message_media(message: &Message) -> usize {
    match message {
        Message::User(user) => user
            .content
            .iter()
            .filter(|content| {
                matches!(
                    content,
                    crate::types::message::UserContent::Image { .. }
                        | crate::types::message::UserContent::MetaImage { .. }
                        | crate::types::message::UserContent::RawImage { .. }
                )
            })
            .count(),
        Message::Assistant(_)
        | Message::System(_)
        | Message::Attachment(_)
        | Message::Progress(_) => 0,
    }
}

fn strip_typed_message_media(mut message: Message, to_remove: &mut usize) -> Message {
    if *to_remove == 0 {
        return message;
    }
    if let Message::User(user) = &mut message {
        user.content.retain(|content| {
            if *to_remove == 0 {
                return true;
            }
            if matches!(
                content,
                crate::types::message::UserContent::Image { .. }
                    | crate::types::message::UserContent::MetaImage { .. }
                    | crate::types::message::UserContent::RawImage { .. }
            ) {
                *to_remove -= 1;
                return false;
            }
            true
        });
    }
    message
}

/// Maps to: CC services/api/claude.ts:956-1015 (typed for UserMessage/AssistantMessage pairs)
///
/// Ensures messages contain at most `limit` media items (images + documents).
/// Strips oldest media first to preserve the most recent.
/// This variant works on the raw user/assistant message slices.
pub fn strip_excess_media_items_typed(
    messages: Vec<MessageParam>,
    limit: usize,
) -> Vec<MessageParam> {
    // Count total media items
    let mut media_count: usize = 0;
    for msg in &messages {
        if let MessageContent::Blocks(blocks) = &msg.content {
            for block in blocks {
                if let Some(block_type) = block.get("type").and_then(|t| t.as_str()) {
                    if block_type == "image" || block_type == "document" {
                        media_count += 1;
                    }
                    if block_type == "tool_result" {
                        if let Some(JsonValue::Array(nested)) = block.get("content") {
                            for n in nested {
                                if let Some(nt) = n.get("type").and_then(|t| t.as_str()) {
                                    if nt == "image" || nt == "document" {
                                        media_count += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if media_count <= limit {
        return messages;
    }

    let mut to_remove = media_count - limit;
    messages
        .into_iter()
        .map(|msg| {
            if to_remove == 0 {
                return msg;
            }
            match msg.content {
                MessageContent::Blocks(blocks) => {
                    let stripped: Vec<serde_json::Value> = blocks
                        .into_iter()
                        .filter_map(|mut block| {
                            if to_remove == 0 {
                                return Some(block);
                            }
                            let block_type = block
                                .get("type")
                                .and_then(|t| t.as_str())
                                .unwrap_or("")
                                .to_string();

                            // Handle nested media in tool_result
                            if block_type == "tool_result" {
                                if let Some(JsonValue::Array(nested)) =
                                    block.get("content").cloned()
                                {
                                    let filtered: Vec<JsonValue> = nested
                                        .into_iter()
                                        .filter(|n| {
                                            if to_remove == 0 {
                                                return true;
                                            }
                                            let nt = n
                                                .get("type")
                                                .and_then(|t| t.as_str())
                                                .unwrap_or("");
                                            if nt == "image" || nt == "document" {
                                                to_remove -= 1;
                                                false
                                            } else {
                                                true
                                            }
                                        })
                                        .collect();
                                    if let Some(obj) = block.as_object_mut() {
                                        obj.insert(
                                            "content".to_string(),
                                            JsonValue::Array(filtered),
                                        );
                                    }
                                }
                                return Some(block);
                            }

                            // Handle top-level media
                            if (block_type == "image" || block_type == "document") && to_remove > 0
                            {
                                to_remove -= 1;
                                return None;
                            }
                            Some(block)
                        })
                        .collect();

                    MessageParam {
                        role: msg.role,
                        content: MessageContent::Blocks(stripped),
                    }
                }
                other => MessageParam {
                    role: msg.role,
                    content: other,
                },
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// cleanupStream
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:2898-2912
///
/// Cleans up stream resources to prevent memory leaks.
/// In Rust, this is a no-op if the stream has already been dropped. The
/// equivalent of aborting the stream controller is dropping the stream
/// or cancelling the associated CancellationToken.
pub fn cleanup_stream<T>(_stream: Option<T>) {
    // In Rust, dropping the stream is sufficient to release resources.
    // The SDK stream type implements Drop which handles cleanup.
    // This function exists to maintain 1:1 call boundary alignment with CC.
}

// ---------------------------------------------------------------------------
// updateUsage
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:2924-2987
///
/// Updates usage statistics with new values from streaming API events.
/// Note: Anthropic's streaming API provides cumulative usage totals, not
/// incremental deltas. Each event contains the complete usage up to that
/// point in the stream.
///
/// Input-related tokens (input_tokens, cache_creation_input_tokens,
/// cache_read_input_tokens) are typically set in message_start and remain
/// constant. message_delta events may send explicit 0 values for these
/// fields, which should not overwrite the values from message_start.
/// We only update these fields if they have a non-null, non-zero value.
pub fn update_usage(
    usage: &NonNullableUsage,
    part_usage: Option<&serde_json::Map<String, JsonValue>>,
) -> NonNullableUsage {
    let part = match part_usage {
        Some(p) => p,
        None => return usage.clone(),
    };

    let get_u64 = |key: &str| -> Option<u64> { part.get(key).and_then(|v| v.as_u64()) };

    let get_nested_u64 = |parent: &str, key: &str| -> Option<u64> {
        part.get(parent)
            .and_then(|v| v.as_object())
            .and_then(|obj| obj.get(key))
            .and_then(|v| v.as_u64())
    };

    NonNullableUsage {
        input_tokens: match get_u64("input_tokens") {
            Some(v) if v > 0 => v,
            _ => usage.input_tokens,
        },
        cache_creation_input_tokens: match get_u64("cache_creation_input_tokens") {
            Some(v) if v > 0 => v,
            _ => usage.cache_creation_input_tokens,
        },
        cache_read_input_tokens: match get_u64("cache_read_input_tokens") {
            Some(v) if v > 0 => v,
            _ => usage.cache_read_input_tokens,
        },
        output_tokens: get_u64("output_tokens").unwrap_or(usage.output_tokens),
        server_tool_use: ServerToolUse {
            web_search_requests: get_nested_u64("server_tool_use", "web_search_requests")
                .unwrap_or(usage.server_tool_use.web_search_requests),
            web_fetch_requests: get_nested_u64("server_tool_use", "web_fetch_requests")
                .unwrap_or(usage.server_tool_use.web_fetch_requests),
        },
        service_tier: usage.service_tier.clone(),
        cache_creation: CacheCreation {
            ephemeral_1h_input_tokens: get_nested_u64(
                "cache_creation",
                "ephemeral_1h_input_tokens",
            )
            .unwrap_or(usage.cache_creation.ephemeral_1h_input_tokens),
            ephemeral_5m_input_tokens: get_nested_u64(
                "cache_creation",
                "ephemeral_5m_input_tokens",
            )
            .unwrap_or(usage.cache_creation.ephemeral_5m_input_tokens),
        },
        inference_geo: usage.inference_geo.clone(),
        iterations: get_u64("iterations").or(usage.iterations),
        speed: part
            .get("speed")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| usage.speed.clone()),
    }
}

// ---------------------------------------------------------------------------
// accumulateUsage
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:2993-3038
///
/// Accumulates usage from one message into a total usage object.
/// Used to track cumulative usage across multiple assistant turns.
pub fn accumulate_usage(
    total_usage: &NonNullableUsage,
    message_usage: &NonNullableUsage,
) -> NonNullableUsage {
    NonNullableUsage {
        input_tokens: total_usage.input_tokens + message_usage.input_tokens,
        cache_creation_input_tokens: total_usage.cache_creation_input_tokens
            + message_usage.cache_creation_input_tokens,
        cache_read_input_tokens: total_usage.cache_read_input_tokens
            + message_usage.cache_read_input_tokens,
        output_tokens: total_usage.output_tokens + message_usage.output_tokens,
        server_tool_use: ServerToolUse {
            web_search_requests: total_usage.server_tool_use.web_search_requests
                + message_usage.server_tool_use.web_search_requests,
            web_fetch_requests: total_usage.server_tool_use.web_fetch_requests
                + message_usage.server_tool_use.web_fetch_requests,
        },
        // Use the most recent service tier
        service_tier: message_usage.service_tier.clone(),
        cache_creation: CacheCreation {
            ephemeral_1h_input_tokens: total_usage.cache_creation.ephemeral_1h_input_tokens
                + message_usage.cache_creation.ephemeral_1h_input_tokens,
            ephemeral_5m_input_tokens: total_usage.cache_creation.ephemeral_5m_input_tokens
                + message_usage.cache_creation.ephemeral_5m_input_tokens,
        },
        // Use the most recent values
        inference_geo: message_usage.inference_geo.clone(),
        iterations: message_usage.iterations,
        speed: message_usage.speed.clone(),
    }
}

// ---------------------------------------------------------------------------
// addCacheBreakpoints
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3063-3211
///
/// Adds cache control markers to messages for the API. Places exactly one
/// message-level cache_control marker per request. The marker position depends
/// on `skip_cache_write`: if true, it goes on the second-to-last message
/// (shared prefix point); otherwise on the last message.
///
pub fn add_cache_breakpoints(
    messages: &[MessageRef<'_>],
    enable_prompt_caching: bool,
    query_source: Option<&str>,
    use_cached_mc: bool,
    new_cache_edits: Option<&CachedMcEditsBlock>,
    pinned_edits: &[CachedMcPinnedEdit],
    skip_cache_write: bool,
) -> Vec<MessageParam> {
    // `skipCacheWrite ? messages.length - 2 : messages.length - 1`
    // (`claude.ts:3089`): -1 marks no message.
    let marker_index = if skip_cache_write {
        messages.len().checked_sub(2)
    } else {
        messages.len().checked_sub(1)
    };

    let mut result: Vec<MessageParam> = messages
        .iter()
        .enumerate()
        .map(|(index, msg_ref)| {
            let add_cache = Some(index) == marker_index;
            match msg_ref {
                MessageRef::User(msg) => user_message_to_message_param(
                    msg,
                    add_cache,
                    enable_prompt_caching,
                    query_source,
                ),
                MessageRef::Assistant(msg) => assistant_message_to_message_param(
                    msg,
                    add_cache,
                    enable_prompt_caching,
                    query_source,
                ),
            }
        })
        .collect();

    if !use_cached_mc {
        return result;
    }

    let mut seen_delete_refs = std::collections::HashSet::new();
    for pinned in pinned_edits {
        let Some(message) = result.get_mut(pinned.user_message_index) else {
            continue;
        };
        if message.role != "user" {
            continue;
        }
        let deduped = deduplicate_cached_mc_edits(&pinned.block, &mut seen_delete_refs);
        if deduped.edits.is_empty() {
            continue;
        }
        let content = ensure_message_param_content_blocks(message);
        insert_block_after_tool_results(
            content,
            serde_json::to_value(&deduped).unwrap_or_default(),
        );
    }

    if let Some(new_cache_edits) = new_cache_edits {
        let deduped = deduplicate_cached_mc_edits(new_cache_edits, &mut seen_delete_refs);
        if !deduped.edits.is_empty() {
            if let Some(message) = result
                .iter_mut()
                .rev()
                .find(|message| message.role == "user")
            {
                let content = ensure_message_param_content_blocks(message);
                insert_block_after_tool_results(
                    content,
                    serde_json::to_value(&deduped).unwrap_or_default(),
                );
                crate::utils::debug::log_for_debugging(&format!(
                    "Added cache_edits block with {} edits",
                    deduped.edits.len()
                ));
                // TODO: Wire official `pinCacheEdits(...)` state once cached
                // microcompact production state is fully ported. The typed
                // `pinned_edits` parameter above preserves the re-insertion
                // behavior without mutating hidden API adapter state.
            }
        }
    }

    if enable_prompt_caching {
        add_cache_references_before_last_cache_control(&mut result);
    }

    result
}

fn deduplicate_cached_mc_edits(
    block: &CachedMcEditsBlock,
    seen_delete_refs: &mut std::collections::HashSet<String>,
) -> CachedMcEditsBlock {
    CachedMcEditsBlock {
        block_type: block.block_type.clone(),
        edits: block
            .edits
            .iter()
            .filter(|edit| seen_delete_refs.insert(edit.cache_reference.clone()))
            .cloned()
            .collect(),
    }
}

fn ensure_message_param_content_blocks(message: &mut MessageParam) -> &mut Vec<serde_json::Value> {
    if let MessageContent::Text(text) = &message.content {
        message.content = MessageContent::Blocks(vec![serde_json::json!({
            "type": "text",
            "text": text,
        })]);
    }
    match &mut message.content {
        MessageContent::Blocks(blocks) => blocks,
        MessageContent::Text(_) => unreachable!("text content converted to blocks above"),
    }
}

fn add_cache_references_before_last_cache_control(messages: &mut [MessageParam]) {
    let last_cache_control_message =
        messages
            .iter()
            .enumerate()
            .fold(None, |last, (index, msg)| {
                let has_cache_control = match &msg.content {
                    MessageContent::Blocks(blocks) => blocks.iter().any(|block| {
                        block
                            .as_object()
                            .is_some_and(|obj| obj.contains_key("cache_control"))
                    }),
                    MessageContent::Text(_) => false,
                };
                if has_cache_control { Some(index) } else { last }
            });

    let Some(last_cache_control_message) = last_cache_control_message else {
        return;
    };

    for message in messages.iter_mut().take(last_cache_control_message) {
        if message.role != "user" {
            continue;
        }
        let MessageContent::Blocks(blocks) = &mut message.content else {
            continue;
        };
        for block in blocks.iter_mut() {
            let tool_use_id = block
                .as_object()
                .filter(|obj| {
                    obj.get("type").and_then(|value| value.as_str()) == Some("tool_result")
                })
                .and_then(|obj| obj.get("tool_use_id"))
                .and_then(|value| value.as_str())
                .map(str::to_string);
            if let Some(tool_use_id) = tool_use_id {
                if let Some(obj) = block.as_object_mut() {
                    obj.insert(
                        "cache_reference".to_string(),
                        serde_json::Value::String(tool_use_id),
                    );
                }
            }
        }
    }
}

/// Reference to either a UserMessage or AssistantMessage for cache breakpoint
/// processing. Avoids cloning messages during the conversion pipeline.
pub enum MessageRef<'a> {
    User(&'a UserMessage),
    Assistant(&'a AssistantMessage),
}

// ---------------------------------------------------------------------------
// buildSystemPromptBlocks
// ---------------------------------------------------------------------------

/// Maps to: CC `services/api/claude.ts:3213-3237` `buildSystemPromptBlocks(...)`.
///
/// `splitSysPromptPrefix` (`utils/api.rs`) does the content-based split —
/// attribution header, CLI sysprompt prefix, static/dynamic boundary — and
/// every block whose `cacheScope` is not null gets `getCacheControl(...)`
/// when prompt caching is enabled.
///
/// IMPORTANT (CC): Do not add any more blocks for caching or you will get a 400.
pub fn build_system_prompt_blocks(
    system_prompt: &SystemPrompt,
    enable_prompt_caching: bool,
    skip_global_cache_for_system_prompt: bool,
    query_source: Option<&str>,
) -> Vec<TextBlockParam> {
    crate::utils::api::split_sys_prompt_prefix(system_prompt, skip_global_cache_for_system_prompt)
        .into_iter()
        .map(|block| {
            let cache_control = if enable_prompt_caching {
                block
                    .cache_scope
                    .map(|scope| get_cache_control(Some(scope), query_source))
            } else {
                None
            };
            TextBlockParam {
                block_type: "text".to_string(),
                text: block.text,
                cache_control,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// adjustParamsForNonStreaming
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3364-3392 non-streaming params shape.
///
/// Adjusts thinking budget when max_tokens is capped for non-streaming fallback.
/// Ensures the API constraint: max_tokens > thinking.budget_tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NonStreamingParams {
    pub max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingConfig>,
    /// All other params pass through.
    #[serde(flatten)]
    pub extra: HashMap<String, JsonValue>,
}

/// Maps to: CC services/api/claude.ts:3364-3392 `adjustParamsForNonStreaming(...)`.
///
/// Caps max_tokens and adjusts thinking budget for non-streaming fallback.
pub fn adjust_params_for_non_streaming(
    params: &NonStreamingParams,
    max_tokens_cap: u32,
) -> NonStreamingParams {
    let capped_max_tokens = params.max_tokens.min(max_tokens_cap);

    let adjusted_thinking = params.thinking.as_ref().map(|thinking| match thinking {
        ThinkingConfig::Enabled {
            budget_tokens: Some(budget),
        } => ThinkingConfig::Enabled {
            budget_tokens: Some((*budget).min((capped_max_tokens as i64) - 1)),
        },
        other => other.clone(),
    });

    NonStreamingParams {
        max_tokens: capped_max_tokens,
        thinking: adjusted_thinking,
        extra: params.extra.clone(),
    }
}

// ---------------------------------------------------------------------------
// getMaxOutputTokensForModel
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3399-3419
///
/// Returns effective max output tokens for a model considering env overrides
/// and slot-reservation cap. The slot-reservation cap (CAPPED_DEFAULT_MAX_TOKENS)
/// is controlled by a GrowthBook feature flag in CC; here it is controlled by
/// the COMETIX_MAX_TOKENS_CAP env var.
pub fn get_max_output_tokens_for_model(model: &str) -> u32 {
    let max_output = get_model_max_output_tokens(model);

    // Slot-reservation cap: drop default to 8k for all models
    let is_cap_enabled = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("COMETIX_MAX_TOKENS_CAP").as_deref(),
    );
    let default_tokens = if is_cap_enabled {
        max_output.default.min(CAPPED_DEFAULT_MAX_TOKENS)
    } else {
        max_output.default
    };

    // Env var override: CLAUDE_CODE_MAX_OUTPUT_TOKENS
    crate::utils::env_validation::validate_bounded_int_env_var(
        "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
        crate::utils::process_env::var("CLAUDE_CODE_MAX_OUTPUT_TOKENS").as_deref(),
        default_tokens as usize,
        max_output.upper_limit as usize,
    )
    .effective as u32
}

// ---------------------------------------------------------------------------
// getNonstreamingFallbackTimeoutMs
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:807-811
///
/// Per-attempt timeout for non-streaming fallback requests, in milliseconds.
/// Reads API_TIMEOUT_MS when set. Remote sessions default to 120s.
/// Otherwise defaults to 300s.
///
/// CC `parseInt(process.env.API_TIMEOUT_MS || '', 10)`, used when truthy. A
/// negative value then fails the SDK's `validatePositiveInteger`, and one
/// above 2^31-1 is a 1 ms `setTimeout`; as in `client.rs`, those take the
/// default here instead (deviation, `ENV_REDESIGN` D9 and §9.2).
pub fn get_nonstreaming_fallback_timeout_ms() -> u64 {
    let override_ms = crate::utils::string_utils::js_parse_int(
        &crate::utils::process_env::var("API_TIMEOUT_MS").unwrap_or_default(),
        Some(10),
    );
    if (1.0..=f64::from(i32::MAX)).contains(&override_ms) {
        return override_ms as u64;
    }
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref(),
    ) {
        120_000
    } else {
        300_000
    }
}

// ---------------------------------------------------------------------------
// getPreviousRequestIdFromMessages
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:928-938
///
/// Extracts the request ID from the most recent assistant message in the
/// conversation. Used to link consecutive API requests in analytics.
pub fn get_previous_request_id_from_messages(messages: &[Message]) -> Option<String> {
    // `msg.requestId` is a truthiness test: an empty id is skipped.
    messages.iter().rev().find_map(|message| match message {
        Message::Assistant(assistant) => assistant
            .request_id()
            .filter(|id| !id.is_empty())
            .map(ToString::to_string),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// anthropic-sdk-rs Phase 1 adapter helpers
// ---------------------------------------------------------------------------

impl Options {
    /// Construct CC `Options` with the common REPL/query defaults.
    ///
    /// Maps to: CC `services/api/claude.ts` `Options` object literals passed into
    /// `queryModel` / `queryModelWithStreaming` (there is no TS factory — call
    /// sites inline `{ model, querySource, ... }`). `abort_signal` is a Rust
    /// seam for the separate TS `signal` parameter on those functions.
    pub fn new(model: String, query_source: ApiQuerySource) -> Self {
        Self {
            model,
            is_non_interactive_session: false,
            query_source,
            agents: Vec::new(),
            has_append_system_prompt: false,
            tool_choice: None,
            extra_tool_schemas: None,
            max_output_tokens_override: None,
            fallback_model: None,
            enable_prompt_caching: None,
            skip_cache_write: Some(false),
            temperature_override: None,
            effort_value: None,
            mcp_tools: Vec::new(),
            has_pending_mcp_servers: None,
            query_tracking: None,
            agent_id: None,
            output_format: None,
            fast_mode: None,
            advisor_model: None,
            allowed_agent_types: None,
            tool_permission_context: None,
            task_budget: None,
            cached_mc_enabled: false,
            cached_mc_new_cache_edits: None,
            cached_mc_pinned_edits: Vec::new(),
            abort_signal: None,
        }
    }
}

#[cfg(test)]
fn local_message_param_to_sdk(
    param: &MessageParam,
) -> anyhow::Result<anthropic_sdk::resources::messages::MessageParam> {
    local_message_param_to_sdk_at(param, None)
}

fn local_message_param_to_sdk_at(
    param: &MessageParam,
    index: Option<usize>,
) -> anyhow::Result<anthropic_sdk::resources::messages::MessageParam> {
    let value = serde_json::to_value(param)?;
    serde_json::from_value(value).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            format_message_param_convert_error(param, index, &error)
        )
    })
}

fn format_message_param_convert_error(
    param: &MessageParam,
    index: Option<usize>,
    error: &serde_json::Error,
) -> String {
    let index_label = index
        .map(|i| format!("message[{i}]"))
        .unwrap_or_else(|| "message".to_string());
    let block_types = super::api_trace::content_block_types(param);
    let mut failed_block_detail = None;
    let mut failed_block_snippet = None;
    if let MessageContent::Blocks(blocks) = &param.content {
        for (block_index, block) in blocks.iter().enumerate() {
            if let Some(detail) = super::api_trace::diagnose_block_convert_error(block) {
                failed_block_detail = Some(format!("block[{block_index}] {detail}"));
                failed_block_snippet = Some(super::api_trace::truncate_json_snippet(block, 2048));
                break;
            }
        }
    }
    let detail = failed_block_detail.unwrap_or_else(|| error.to_string());
    let mut message = format!(
        "failed to convert Cometix message to SDK MessageParam: {index_label} role={} block_types={:?}: {detail}",
        param.role, block_types
    );
    if let Some(snippet) = failed_block_snippet {
        message.push_str(&format!(" snippet={snippet}"));
    }
    message
}

fn convert_local_messages_to_sdk(
    local_messages: &[MessageParam],
    trace: &super::api_trace::ApiTrace,
) -> anyhow::Result<Vec<anthropic_sdk::resources::messages::MessageParam>> {
    let mut sdk_messages = Vec::with_capacity(local_messages.len());
    for (index, param) in local_messages.iter().enumerate() {
        match local_message_param_to_sdk_at(param, Some(index)) {
            Ok(sdk) => {
                super::api_trace::emit(
                    trace,
                    "convert_ok",
                    serde_json::json!({
                        "message_index": index,
                        "role": param.role,
                        "block_types": super::api_trace::content_block_types(param),
                    }),
                );
                sdk_messages.push(sdk);
            }
            Err(error) => {
                let mut failed_block = None;
                let mut failed_block_index = None;
                if let MessageContent::Blocks(blocks) = &param.content {
                    for (block_index, block) in blocks.iter().enumerate() {
                        if super::api_trace::diagnose_block_convert_error(block).is_some() {
                            failed_block_index = Some(block_index);
                            failed_block = Some(block.clone());
                            break;
                        }
                    }
                }
                super::api_trace::emit_always_when_enabled(
                    trace,
                    "convert_error",
                    serde_json::json!({
                        "message_index": index,
                        "role": param.role,
                        "block_types": super::api_trace::content_block_types(param),
                        "error": error.to_string(),
                        "failed_block_index": failed_block_index,
                        "failed_block": failed_block.as_ref().map(|block| {
                            serde_json::Value::String(
                                super::api_trace::truncate_json_snippet(block, 2048),
                            )
                        }),
                    }),
                );
                return Err(error);
            }
        }
    }
    Ok(sdk_messages)
}

fn sdk_system_prompt_from_blocks(
    blocks: &[TextBlockParam],
) -> anyhow::Result<Option<anthropic_sdk::resources::messages::SystemPrompt>> {
    if blocks.is_empty() {
        return Ok(None);
    }
    let value = serde_json::to_value(blocks)?;
    let sdk_blocks = serde_json::from_value(value).map_err(|error| {
        anyhow::anyhow!("failed to convert Cometix system prompt blocks to SDK params: {error}")
    })?;
    Ok(Some(
        anthropic_sdk::resources::messages::SystemPrompt::Blocks(sdk_blocks),
    ))
}

fn local_thinking_config_to_sdk(
    thinking: &ThinkingConfig,
    model: &str,
    max_output_tokens: u32,
) -> anthropic_sdk::resources::messages::ThinkingConfig {
    if matches!(thinking, ThinkingConfig::Disabled) || !model_supports_thinking(model) {
        return anthropic_sdk::resources::messages::ThinkingConfig::Disabled;
    }

    match thinking {
        ThinkingConfig::Disabled => anthropic_sdk::resources::messages::ThinkingConfig::Disabled,
        ThinkingConfig::Adaptive if model_supports_adaptive_thinking(model) => {
            anthropic_sdk::resources::messages::ThinkingConfig::Adaptive
        }
        ThinkingConfig::Adaptive => anthropic_sdk::resources::messages::ThinkingConfig::Enabled {
            budget_tokens: max_thinking_tokens_for_model(model, max_output_tokens) as i64,
        },
        ThinkingConfig::Enabled { budget_tokens } => {
            let requested = budget_tokens
                .unwrap_or_else(|| max_thinking_tokens_for_model(model, max_output_tokens) as i64);
            anthropic_sdk::resources::messages::ThinkingConfig::Enabled {
                budget_tokens: requested
                    .min((max_output_tokens as i64).saturating_sub(1))
                    .max(1),
            }
        }
    }
}

fn max_thinking_tokens_for_model(model: &str, max_output_tokens: u32) -> u32 {
    get_max_output_tokens_for_model(model)
        .min(max_output_tokens)
        .saturating_sub(1)
        .max(1)
}

fn should_use_cached_mc_for_request(options: &Options) -> bool {
    // Maps to CC `services/api/claude.ts` `useCachedMC`: cached microcompact
    // cache_edits body blocks are first-party REPL-main-thread only. The beta
    // header can be latched separately, but provider/source-incompatible calls
    // must not receive cache_edits/cache_reference blocks.
    let requested = options.cached_mc_enabled
        || options.cached_mc_new_cache_edits.is_some()
        || !options.cached_mc_pinned_edits.is_empty();
    requested
        && crate::utils::model::providers::get_api_provider()
            == crate::utils::model::providers::ApiProvider::FirstParty
        && options.query_source == "repl_main_thread"
}

#[derive(Debug, Clone, Default)]
struct SdkPrivateBodyOverrides {
    messages: Option<JsonValue>,
    system: Option<JsonValue>,
}

#[derive(Debug)]
struct SdkMessageCreatePlan {
    // Official `paramsFromContext` returns the object passed to
    // `anthropic.beta.messages.create`.
    params: anthropic_sdk::resources::beta::messages::BetaMessageCreateParams,
    private_body_overrides: SdkPrivateBodyOverrides,
}

/// Maps to CC `services/api/claude.ts` `paramsFromContext(...)`. CC's params
/// object goes to `anthropic.beta.messages.create` as JSON, its messages as
/// CC built them (cache-editing fields and blocks the SDK's types do not
/// describe included). The plan's typed `BetaMessageCreateParams` carry the
/// other fields; the messages, and a system prompt with private fields, are
/// overlaid as JSON through `RequestOptions` body patches.
fn build_sdk_message_create_plan(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
) -> anyhow::Result<SdkMessageCreatePlan> {
    let trace =
        super::api_trace::current_trace().unwrap_or_else(|| super::api_trace::ApiTrace::new(1));
    super::api_trace::set_current_trace(Some(trace.clone()));
    let enable_prompt_caching = options
        .enable_prompt_caching
        .unwrap_or_else(|| get_prompt_caching_enabled(&options.model));
    // Maps to CC `services/api/claude.ts:1117-1236`, which settles tool search
    // before the messages are normalized: `isToolSearchEnabled(..., tools,
    // ...)`, `deferredToolNames`, and `filteredTools` are all derived from
    // the `tools` PARAMETER. `options.mcpTools` exists on CC's Options
    // (`:694`) but has no reader anywhere in CC; chaining it in here appended
    // the raw `appState.mcp.tools` on top of an already-assembled pool, which
    // (a) bypassed `assembleToolPool`'s MCP deny filter (`tools.ts:352`) and
    // (b) put a second copy of every MCP tool definition on the wire.
    let request_tools = tools;
    let mut tool_search_enabled = crate::utils::tool_search::is_tool_search_enabled_for_request(
        &options.model,
        request_tools,
    );
    let deferred_tool_names = if tool_search_enabled {
        request_tools
            .iter()
            .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
            .map(|tool| tool.name.clone())
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        std::collections::BTreeSet::new()
    };
    if tool_search_enabled
        && deferred_tool_names.is_empty()
        && !options.has_pending_mcp_servers.unwrap_or(false)
    {
        // Maps to CC: `Tool search disabled: no deferred tools available to search`
        crate::utils::debug::log_for_debugging(
            "Tool search disabled: no deferred tools available to search",
        );
        tool_search_enabled = false;
    }
    let discovered_tool_names = if tool_search_enabled {
        crate::utils::tool_search::extract_discovered_tool_names(messages)
    } else {
        std::collections::BTreeSet::new()
    };
    // Maps to CC `claude.ts:1150-1172` `filteredTools`: without tool search,
    // every tool but ToolSearch; with it, ToolSearch, the tools never
    // deferred, and the deferred ones already discovered.
    let filtered_tools = request_tools
        .iter()
        .filter(|tool| {
            if !tool_search_enabled {
                return !crate::types::tools::tool_matches_name(
                    tool,
                    crate::tools::tool_search_tool::prompt::TOOL_SEARCH_TOOL_NAME,
                );
            }
            if crate::types::tools::tool_matches_name(
                tool,
                crate::tools::tool_search_tool::prompt::TOOL_SEARCH_TOOL_NAME,
            ) {
                return true;
            }
            !deferred_tool_names.contains(&tool.name) || discovered_tool_names.contains(&tool.name)
        })
        .cloned()
        .collect::<Vec<_>>();
    // CC `:1266`: the messages are normalized against `filteredTools`, so a
    // `tool_reference` naming a tool left out of this request leaves.
    let normalized = crate::utils::messages::normalize_messages_for_api_with_model(
        messages.to_vec(),
        &filtered_tools,
        Some(&options.model),
    );
    // CC `:1269-1297`: a request without tool search carries no
    // `tool_reference` block. (CC also drops the tool_use `caller` field
    // here; the port never keeps that field.)
    let normalized = if tool_search_enabled {
        normalized
    } else {
        normalized
            .into_iter()
            .map(|message| match message {
                Message::User(user) => Message::User(
                    crate::utils::messages::strip_tool_reference_blocks_from_user_message(user),
                ),
                other => other,
            })
            .collect()
    };
    let normalized_api_messages = crate::utils::messages::ensure_tool_result_pairing(normalized);
    super::api_trace::emit(
        &trace,
        "normalize",
        serde_json::json!({
            "input_count": messages.len(),
            "normalized_count": normalized_api_messages.len(),
            "query_source": options.query_source,
            "model": options.model,
        }),
    );
    let api_messages = if should_strip_advisor_blocks_for_request(options) {
        crate::utils::messages::strip_advisor_blocks(normalized_api_messages)
    } else {
        normalized_api_messages
    };
    // Maps to CC `claude.ts:1322-1325`: compute fingerprint from first user
    // message for attribution. Must run BEFORE injecting synthetic messages
    // (e.g. deferred tool names) so the fingerprint reflects the actual user
    // input.
    let fingerprint = crate::utils::fingerprint::compute_fingerprint_from_messages(&api_messages);
    // Maps to CC `claude.ts:1327-1344`: unless the persisted
    // `deferred_tools_delta` attachments announce them, the deferred tools
    // are listed by name in a meta user message ahead of the conversation.
    let api_messages =
        if tool_search_enabled && !crate::utils::tool_search::is_deferred_tools_delta_enabled() {
            let mut deferred_tool_list = request_tools
                .iter()
                .filter(|tool| deferred_tool_names.contains(&tool.name))
                .map(crate::tools::tool_search_tool::prompt::format_deferred_tool_line)
                .collect::<Vec<_>>();
            // Tool names are ASCII, so byte order is JS's default sort order.
            deferred_tool_list.sort();
            if deferred_tool_list.is_empty() {
                api_messages
            } else {
                std::iter::once(Message::User(
                    crate::utils::messages::create_user_message_with_meta(
                        format!(
                            "<available-deferred-tools>\n{}\n</available-deferred-tools>",
                            deferred_tool_list.join("\n")
                        ),
                        true,
                    ),
                ))
                .chain(api_messages)
                .collect()
            }
        } else {
            api_messages
        };
    let message_refs = api_messages
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(MessageRef::User(user)),
            Message::Assistant(assistant) => Some(MessageRef::Assistant(assistant)),
            // Progress never reaches the API payload (CC filters it out of
            // messagesForAPI alongside the other non-model members).
            Message::System(_) | Message::Attachment(_) | Message::Progress(_) => None,
        })
        .collect::<Vec<_>>();
    let local_messages = add_cache_breakpoints(
        &message_refs,
        enable_prompt_caching,
        Some(&options.query_source),
        should_use_cached_mc_for_request(options),
        options.cached_mc_new_cache_edits.as_ref(),
        &options.cached_mc_pinned_edits,
        options.skip_cache_write.unwrap_or(false),
    );
    super::api_trace::emit(
        &trace,
        "cache_breakpoints",
        serde_json::json!({
            "message_count": local_messages.len(),
            "enable_prompt_caching": enable_prompt_caching,
            "cached_mc": should_use_cached_mc_for_request(options),
        }),
    );

    let local_messages = strip_excess_media_items_typed(local_messages, API_MAX_MEDIA_PER_REQUEST);
    if local_messages.is_empty() {
        anyhow::bail!("cannot query model without at least one user or assistant message");
    }
    // CC sends the messages as it built them: `anthropic.beta.messages.create`
    // writes the params object as JSON (`claude.ts:1822-1834`). They go as the
    // body's `messages`, whole, and the typed params carry none. The SDK's
    // typed request params cannot hold every block (a Files API source, a
    // block only the beta API has, a citation's keys); converting to them is
    // a trace diagnostic only (`convert_ok` / `convert_error`), made when
    // tracing is on, and fails nothing.
    let raw_messages = serde_json::to_value(&local_messages)?;
    if super::api_trace::trace_level().is_enabled() {
        let (sdk_compatible_messages, _) = strip_private_cache_extensions_for_sdk(&local_messages);
        let _ = convert_local_messages_to_sdk(&sdk_compatible_messages, &trace);
    }

    let skip_global_cache_for_system_prompt = should_use_global_cache_scope()
        && filtered_tools.iter().any(|tool| {
            tool.is_mcp && !(tool_search_enabled && deferred_tool_names.contains(&tool.name))
        });
    // Maps to CC `claude.ts:1358-1369`: `systemPrompt = asSystemPrompt([
    //   getAttributionHeader(fingerprint),
    //   getCLISyspromptPrefix({ isNonInteractive, hasAppendSystemPrompt }),
    //   ...systemPrompt,
    // ].filter(Boolean))` — the two leading blocks are what the server's
    // Claude Code cache policy prefix-matches on; `filter(Boolean)` drops the
    // header when attribution is disabled (empty string).
    let system_prompt = std::iter::once(crate::constants::system::get_attribution_header(
        &fingerprint,
    ))
    .chain(std::iter::once(
        crate::constants::system::get_cli_sysprompt_prefix(
            options.is_non_interactive_session,
            options.has_append_system_prompt,
        )
        .to_string(),
    ))
    .chain(system_prompt.iter().cloned())
    .filter(|block| !block.is_empty())
    .collect::<SystemPrompt>();
    // CC: logAPIPrefix(systemPrompt) — joins with analytics.
    let local_system_blocks = build_system_prompt_blocks(
        &system_prompt,
        enable_prompt_caching,
        skip_global_cache_for_system_prompt,
        Some(&options.query_source),
    );
    let private_system = local_system_blocks
        .iter()
        .any(|block| {
            block
                .cache_control
                .as_ref()
                .and_then(|cache_control| cache_control.scope.as_ref())
                .is_some()
        })
        .then(|| serde_json::to_value(&local_system_blocks))
        .transpose()?;
    let system = sdk_system_prompt_from_blocks(&local_system_blocks)?;
    // Maps to CC `claude.ts:1231-1246`: `filteredTools.map(tool =>
    // toolToAPISchema(tool, { getToolPermissionContext, tools, agents,
    // allowedAgentTypes, model, deferLoading }))`. Note CC passes the FULL
    // `tools` parameter (not filteredTools) into the options bag "so that
    // ToolSearchTool's prompt can list ALL available MCP tools"
    // (claude.ts:1232-1234); only the mapped list is filtered.
    let prompt_permission_context = options.tool_permission_context.clone().unwrap_or_default();
    let mut sdk_tools = filtered_tools
        .iter()
        .map(|tool| {
            crate::utils::api::tool_to_api_schema(
                tool,
                crate::utils::api::ToolToApiSchemaOptions {
                    model: Some(&options.model),
                    defer_loading: tool_search_enabled && deferred_tool_names.contains(&tool.name),
                    tool_permission_context: &prompt_permission_context,
                    tools: request_tools,
                    agents: &options.agents,
                    allowed_agent_types: options.allowed_agent_types.as_deref(),
                },
            )
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if tool_search_enabled {
        let included_deferred = filtered_tools
            .iter()
            .filter(|tool| deferred_tool_names.contains(&tool.name))
            .count();
        // Maps to CC: `Dynamic tool loading: N/M deferred tools included`
        crate::utils::debug::log_for_debugging(&format!(
            "Dynamic tool loading: {included_deferred}/{} deferred tools included",
            deferred_tool_names.len()
        ));
    }
    if let Some(extra_tool_schemas) = options.extra_tool_schemas.as_ref() {
        for schema in extra_tool_schemas {
            sdk_tools.push(sdk_tool_union_from_json(schema.clone())?);
        }
    }
    if let Some(advisor_model) = options.advisor_model.as_ref() {
        // Maps to CC: `[AdvisorTool] Server-side tool enabled with …`
        crate::utils::debug::log_for_debugging(&format!(
            "[AdvisorTool] Server-side tool enabled with {advisor_model} as the advisor model"
        ));
        sdk_tools.push(sdk_tool_union_from_json(serde_json::json!({
            "type": "advisor_20260301",
            "name": "advisor",
            "model": advisor_model,
        }))?);
    }

    let max_tokens = options
        .max_output_tokens_override
        .unwrap_or_else(|| get_max_output_tokens_for_model(&options.model));
    let sdk_thinking = local_thinking_config_to_sdk(thinking_config, &options.model, max_tokens);
    let temperature = if matches!(
        &sdk_thinking,
        anthropic_sdk::resources::messages::ThinkingConfig::Disabled
    ) {
        Some(options.temperature_override.unwrap_or(1.0))
    } else {
        None
    };

    let params = anthropic_sdk::resources::beta::messages::BetaMessageCreateParams {
        max_tokens: max_tokens as i64,
        messages: Vec::new(),
        model: normalize_model_string_for_api(&options.model),
        system,
        temperature,
        thinking: Some(sdk_thinking),
        metadata: Some(anthropic_sdk::resources::messages::Metadata {
            user_id: Some(get_api_metadata().user_id),
        }),
        tools: if sdk_tools.is_empty() {
            None
        } else {
            Some(
                sdk_tools
                    .into_iter()
                    .map(anthropic_sdk::resources::beta::messages::BetaToolUnion::Base)
                    .collect(),
            )
        },
        tool_choice: sdk_tool_choice_from_options(options)?,
        output_config: sdk_output_config_from_options(options)?,
        stream: Some(true),
        ..Default::default()
    };

    let private_body_overrides = SdkPrivateBodyOverrides {
        messages: Some(raw_messages),
        system: private_system,
    };
    let effective_body = sdk_message_body_with_private_overrides(&params, &private_body_overrides)
        .unwrap_or(JsonValue::Null);
    let tool_count = params.tools.as_ref().map(|t| t.len()).unwrap_or(0);
    super::api_trace::emit(
        &trace,
        "params_ready",
        serde_json::json!({
            "model": params.model,
            "message_count": local_messages.len(),
            "tool_count": tool_count,
            "max_tokens": params.max_tokens,
            "params": effective_body.clone(),
        }),
    );
    if !effective_body.is_null() {
        // Maps to CC `query.ts:588-590`
        // `createDumpPromptsFetch(toolUseContext.agentId ?? config.sessionId)`
        // — the dump file and its `dumpState` entry are keyed per SUBAGENT, and
        // `dump_prompts.rs` falls back to the session id when the id is absent.
        super::dump_prompts::dump_request_value(
            &effective_body,
            options.agent_id.as_ref().map(|id| id.0.as_str()),
        );
    }

    Ok(SdkMessageCreatePlan {
        params,
        private_body_overrides,
    })
}

/// The plan's params object as the request sends it: the typed params with
/// the messages and system overlaid (the request options' patches aside).
#[cfg(test)]
fn build_sdk_message_create_params(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
) -> anyhow::Result<JsonValue> {
    let plan =
        build_sdk_message_create_plan(messages, system_prompt, thinking_config, tools, options)?;
    sdk_message_body_with_private_overrides(&plan.params, &plan.private_body_overrides)
}

fn strip_private_cache_extensions_for_sdk(messages: &[MessageParam]) -> (Vec<MessageParam>, bool) {
    let mut sanitized = messages.to_vec();
    let mut changed = false;
    for message in &mut sanitized {
        let MessageContent::Blocks(blocks) = &mut message.content else {
            continue;
        };
        blocks.retain_mut(|block| {
            if block.get("type").and_then(JsonValue::as_str) == Some("cache_edits") {
                changed = true;
                return false;
            }
            let Some(object) = block.as_object_mut() else {
                return true;
            };
            changed |= object.remove("cache_reference").is_some();
            if let Some(cache_control) = object
                .get_mut("cache_control")
                .and_then(JsonValue::as_object_mut)
            {
                changed |= cache_control.remove("scope").is_some();
            }
            true
        });
    }
    (sanitized, changed)
}

fn sdk_message_body_with_private_overrides(
    params: &anthropic_sdk::resources::beta::messages::BetaMessageCreateParams,
    overrides: &SdkPrivateBodyOverrides,
) -> anyhow::Result<JsonValue> {
    let mut body = serde_json::to_value(params)?;
    let object = body.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!("SDK BetaMessageCreateParams did not serialize to an object")
    })?;
    if let Some(messages) = overrides.messages.as_ref() {
        object.insert("messages".to_string(), messages.clone());
    }
    if let Some(system) = overrides.system.as_ref() {
        object.insert("system".to_string(), system.clone());
    }
    Ok(body)
}

/// The inverse of [`sdk_message_body_with_private_overrides`] for a body
/// headed back into the typed params: its `messages` (left as `[]`, which
/// the typed params require) and its `system`, to go as body patches.
fn take_sdk_private_body_overrides(body: &mut JsonValue) -> SdkPrivateBodyOverrides {
    let Some(object) = body.as_object_mut() else {
        return SdkPrivateBodyOverrides::default();
    };
    SdkPrivateBodyOverrides {
        messages: object.insert("messages".to_string(), JsonValue::Array(Vec::new())),
        system: object.remove("system"),
    }
}

/// Puts the body's `messages` and `system` ahead of the request's other
/// patches: CC spreads `...extraBodyParams` after them (`claude.ts:1701`,
/// `:1723`), so a `CLAUDE_CODE_EXTRA_BODY` key of the same name wins.
fn apply_sdk_private_body_overrides(
    request_options: &mut anthropic_sdk::RequestOptions,
    overrides: &SdkPrivateBodyOverrides,
) {
    let mut patches = Vec::new();
    if let Some(messages) = overrides.messages.as_ref() {
        patches.push(anthropic_sdk::JsonBodyPatch::set(
            "messages",
            messages.clone(),
        ));
    }
    if let Some(system) = overrides.system.as_ref() {
        patches.push(anthropic_sdk::JsonBodyPatch::set("system", system.clone()));
    }
    patches.append(&mut request_options.json_body_patches);
    request_options.json_body_patches = patches;
}

/// Rust carrier for CC `queryModelWithStreaming(...)`'s closure-captured
/// `betas`, `useBetas`, Tool Search header, and original `options.model`.
#[derive(Debug, Clone)]
struct SdkRequestBetaCapture {
    betas: Vec<String>,
    emit_betas: bool,
    tool_search_header: Option<String>,
    original_model: String,
}

#[derive(Debug, Clone, Default)]
struct SdkRequestOptionsPlan {
    betas: Vec<String>,
    emit_betas: bool,
    extra_body_params: serde_json::Map<String, JsonValue>,
    output_config: serde_json::Map<String, JsonValue>,
    context_management: Option<JsonValue>,
}

/// Maps to CC `services/api/claude.ts` `paramsFromContext(...)` request
/// option side effects: beta headers and extra body fields are attached outside
/// the stable SDK `MessageCreateParams` shape while the generated body remains
/// owned by the SDK resource helper.
/// Applies one retry-local CC `paramsFromContext(...)` evaluation to an
/// immutable request-level beta capture.
fn build_sdk_message_request_options(
    messages: &[Message],
    thinking_config: &ThinkingConfig,
    options: &Options,
    capture: &SdkRequestBetaCapture,
    params: Option<&mut anthropic_sdk::resources::beta::messages::BetaMessageCreateParams>,
    mut base: anthropic_sdk::RequestOptions,
) -> anyhow::Result<anthropic_sdk::RequestOptions> {
    let plan = params_from_context(messages, thinking_config, options, capture)?;

    // Maps to CC `queryModelWithStreaming` / fetch `signal: abortController.signal`.
    if base.signal.is_none() {
        base.signal = options.abort_signal.clone();
    }

    if plan.emit_betas {
        // Official `paramsFromContext` also spreads `...(useBetas && { betas })`
        // onto the object passed to `anthropic.beta.messages.create`.
        if let Some(params) = params {
            params.betas = Some(plan.betas.clone());
        }
        let mut headers = base.headers.take().unwrap_or_default();
        headers.insert("anthropic-beta".to_string(), Some(plan.betas.join(",")));
        base.headers = Some(headers);
    }

    // In CC's order (`claude.ts:1718-1726`): `context_management`, then
    // `...extraBodyParams`, which can overwrite it, then `output_config`.
    if let Some(context_management) = plan.context_management {
        base.json_body_patches
            .push(anthropic_sdk::JsonBodyPatch::set(
                "context_management",
                context_management,
            ));
    }
    for (key, value) in plan.extra_body_params {
        base.json_body_patches
            .push(anthropic_sdk::JsonBodyPatch::set(key, value));
    }
    if !plan.output_config.is_empty() {
        base.json_body_patches
            .push(anthropic_sdk::JsonBodyPatch::set(
                "output_config",
                JsonValue::Object(plan.output_config),
            ));
    }

    Ok(base)
}

#[cfg(test)]
fn sdk_request_beta_capture_for_testing(
    tools: &[Tool],
    options: &Options,
) -> SdkRequestBetaCapture {
    // Same `tools`-parameter-only derivation as the production capture; see the
    // note in `build_sdk_message_create_plan` (CC `claude.ts:1120-1236`).
    let request_tools = tools;
    let mut tool_search_enabled = crate::utils::tool_search::is_tool_search_enabled_for_request(
        &options.model,
        request_tools,
    );
    let deferred_tool_names = if tool_search_enabled {
        request_tools
            .iter()
            .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
            .map(|tool| tool.name.clone())
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        std::collections::BTreeSet::new()
    };
    if tool_search_enabled
        && deferred_tool_names.is_empty()
        && !options.has_pending_mcp_servers.unwrap_or(false)
    {
        tool_search_enabled = false;
    }

    let is_agentic_query = is_agentic_query_source(&options.query_source);
    let provider = crate::utils::model::providers::get_api_provider();
    let mut betas = get_merged_betas(&options.model, is_agentic_query);
    // Maps to CC `services/api/claude.ts:1028-1031`: Advisor appends at its
    // source position without a local includes guard.
    if options.advisor_model.is_some() {
        betas.push(ADVISOR_BETA_HEADER.to_string());
    }
    let tool_search_header = if tool_search_enabled {
        Some(get_tool_search_beta_header().to_string())
    } else {
        None
    };
    if let Some(tool_search_header) = tool_search_header.as_ref() {
        if provider != crate::utils::model::providers::ApiProvider::Bedrock
            && !betas.contains(tool_search_header)
        {
            betas.push(tool_search_header.clone());
        }
    }
    if should_use_global_cache_scope()
        && !betas.contains(&PROMPT_CACHING_SCOPE_BETA_HEADER.to_string())
    {
        betas.push(PROMPT_CACHING_SCOPE_BETA_HEADER.to_string());
    }

    // Maps to CC `services/api/claude.ts:1326,1515-1728`: `useBetas` and
    // base betas are captured once before Tool projection and retry-local
    // effort/task-budget/outputFormat additions.
    let emit_betas = !betas.is_empty();
    SdkRequestBetaCapture {
        betas,
        emit_betas,
        tool_search_header,
        original_model: options.model.clone(),
    }
}

#[cfg(test)]
fn build_sdk_request_options_plan(
    messages: &[Message],
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
) -> anyhow::Result<SdkRequestOptionsPlan> {
    let capture = sdk_request_beta_capture_for_testing(tools, options);
    params_from_context(messages, thinking_config, options, &capture)
}

/// Maps to: CC `services/api/claude.ts:1538-1728` local
/// `paramsFromContext`; pure projection of one retry-local invocation.
fn params_from_context(
    messages: &[Message],
    thinking_config: &ThinkingConfig,
    options: &Options,
    capture: &SdkRequestBetaCapture,
) -> anyhow::Result<SdkRequestOptionsPlan> {
    let mut betas = capture.betas.clone();
    let emit_betas = capture.emit_betas;
    let provider = crate::utils::model::providers::get_api_provider();
    let bedrock_betas = if provider == crate::utils::model::providers::ApiProvider::Bedrock {
        let mut headers = get_bedrock_extra_body_params_betas(&options.model);
        // Maps to CC `services/api/claude.ts:1548-1554`: this is array
        // concatenation, not an includes-guarded merge.
        if let Some(tool_search_header) = capture.tool_search_header.as_ref() {
            headers.push(tool_search_header.clone());
        }
        headers
    } else {
        Vec::new()
    };
    let mut extra_body_params = if bedrock_betas.is_empty() {
        get_extra_body_params(None)
    } else {
        get_extra_body_params(Some(&bedrock_betas))
    };
    let mut output_config = take_extra_body_output_config(&mut extra_body_params);

    let applied_effort =
        resolve_applied_effort(&capture.original_model, options.effort_value.as_ref());
    configure_effort_params(
        applied_effort.as_ref(),
        &mut output_config,
        &mut extra_body_params,
        &mut betas,
        &capture.original_model,
    );
    configure_task_budget_params(options.task_budget.as_ref(), &mut output_config, &mut betas);

    if let Some(output_format) = options.output_format.as_ref() {
        if !output_config.contains_key("format") {
            output_config.insert("format".to_string(), output_format.clone());
            if model_supports_structured_outputs(&capture.original_model)
                && !betas.contains(&STRUCTURED_OUTPUTS_BETA_HEADER.to_string())
            {
                betas.push(STRUCTURED_OUTPUTS_BETA_HEADER.to_string());
            }
        }
    }

    let max_tokens = options
        .max_output_tokens_override
        .unwrap_or_else(|| get_max_output_tokens_for_model(&options.model));
    let sdk_thinking = local_thinking_config_to_sdk(thinking_config, &options.model, max_tokens);
    let has_thinking = !matches!(
        sdk_thinking,
        anthropic_sdk::resources::messages::ThinkingConfig::Disabled
    ) && !crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_THINKING").as_deref(),
    );
    let context_management = if betas.contains(&CONTEXT_MANAGEMENT_BETA_HEADER.to_string()) {
        crate::services::compact::api_microcompact::get_api_context_management(
            has_thinking,
            betas.contains(&REDACT_THINKING_BETA_HEADER.to_string()),
            false,
        )
    } else {
        None
    };

    let _ = messages;
    Ok(SdkRequestOptionsPlan {
        betas,
        emit_betas,
        extra_body_params,
        output_config,
        context_management,
    })
}

fn is_agentic_query_source(query_source: &str) -> bool {
    query_source.starts_with("repl_main_thread")
        || query_source.starts_with("agent:")
        || query_source == "sdk"
        || query_source == "hook_agent"
        || query_source == "verification_agent"
}

fn should_strip_advisor_blocks_for_request(options: &Options) -> bool {
    // Maps to: CC `services/api/claude.ts` advisor request setup and
    // `stripAdvisorBlocks(...)` gate. The API rejects advisor server-tool
    // history without the advisor beta; when the beta is present (because the
    // advisor tool is enabled or explicitly supplied via ANTHROPIC_BETAS), the
    // history must be preserved for continuation parity.
    if options.advisor_model.is_some() {
        return false;
    }
    !get_merged_betas(
        &options.model,
        is_agentic_query_source(&options.query_source),
    )
    .iter()
    .any(|beta| beta == ADVISOR_BETA_HEADER)
}

fn take_extra_body_output_config(
    extra_body_params: &mut serde_json::Map<String, JsonValue>,
) -> serde_json::Map<String, JsonValue> {
    match extra_body_params.remove("output_config") {
        Some(JsonValue::Object(output_config)) => output_config,
        Some(value) => {
            extra_body_params.insert("output_config".to_string(), value);
            serde_json::Map::new()
        }
        None => serde_json::Map::new(),
    }
}

fn sdk_tool_union_from_json(
    value: serde_json::Value,
) -> anyhow::Result<anthropic_sdk::resources::messages::ToolUnion> {
    Ok(anthropic_sdk::resources::messages::ToolUnion::Raw(value))
}

fn sdk_tool_choice_from_options(
    options: &Options,
) -> anyhow::Result<Option<anthropic_sdk::resources::messages::ToolChoice>> {
    let Some(tool_choice) = options.tool_choice.as_ref() else {
        return Ok(None);
    };
    serde_json::from_value(tool_choice.clone())
        .map(Some)
        .map_err(|error| anyhow::anyhow!("failed to convert tool_choice to SDK params: {error}"))
}

fn sdk_output_config_from_options(
    options: &Options,
) -> anyhow::Result<Option<anthropic_sdk::resources::messages::OutputConfig>> {
    let Some(output_format) = options.output_format.as_ref() else {
        return Ok(None);
    };

    // Maps to: CC `services/api/claude.ts` merging
    // `options.outputFormat` into `output_config.format` before request
    // creation. Beta-header/provider gating remains in the direct SDK adapter
    // TODO surface; keeping the body field here lets queryHaiku/queryWithModel
    // and the main query seam preserve structured-output requests.
    let format = match serde_json::from_value::<anthropic_sdk::resources::messages::JsonOutputFormat>(
        output_format.clone(),
    ) {
        Ok(format) => format,
        Err(_) => anthropic_sdk::resources::messages::JsonOutputFormat {
            schema: output_format.clone(),
            type_name: "json_schema".to_string(),
        },
    };

    Ok(Some(anthropic_sdk::resources::messages::OutputConfig {
        effort: None,
        format: Some(format),
    }))
}

/// Rust-only: CC shows raw error text unredacted. Credential values (and the
/// variable names) are masked; the text is otherwise left as is, newlines
/// included, because it becomes CC's `errorDetails` and message text.
fn sdk_error_message_without_secrets(error: impl std::fmt::Display) -> String {
    let mut sanitized = error.to_string();
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        sanitized = sanitized.replace(key, "<redacted>");
        if let Some(secret) = crate::utils::process_env::var(key) {
            let trimmed = secret.trim();
            if !trimmed.is_empty() {
                sanitized = sanitized.replace(trimmed, "<redacted>");
            }
        }
    }
    sanitized
}

pub async fn query_model_streaming_text(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    options: &Options,
) -> anyhow::Result<String> {
    let items =
        query_model_streaming_items(messages, system_prompt, thinking_config, options).await?;
    Ok(items
        .into_iter()
        .filter_map(|item| match item {
            ClaudeStreamItem::Text(text) => Some(text.text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(""))
}

pub async fn query_model_streaming_items(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    options: &Options,
) -> anyhow::Result<Vec<ClaudeStreamItem>> {
    let client = super::client::get_anthropic_client(super::client::GetAnthropicClientOptions {
        api_key: None,
        max_retries: 2,
        model: Some(options.model.clone()),
        source: Some(options.query_source.clone()),
    })
    .await?
    .build()?;
    let beta_capture = {
        // This text-only helper builds its plan with an EMPTY tool list (see the
        // `&[]` argument below), so the beta capture must gate on the same list.
        // It previously gated on `options.mcp_tools`, which no caller ever fills
        // and which CC never reads (`claude.ts:694` declared, zero readers).
        let request_tools: &[Tool] = &[];
        let mut tool_search_enabled = crate::utils::tool_search::is_tool_search_enabled_for_request(
            &options.model,
            request_tools,
        );
        let deferred_tool_names = if tool_search_enabled {
            request_tools
                .iter()
                .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
                .map(|tool| tool.name.clone())
                .collect::<std::collections::BTreeSet<_>>()
        } else {
            std::collections::BTreeSet::new()
        };
        if tool_search_enabled
            && deferred_tool_names.is_empty()
            && !options.has_pending_mcp_servers.unwrap_or(false)
        {
            tool_search_enabled = false;
        }
        let mut betas = get_merged_betas(
            &options.model,
            is_agentic_query_source(&options.query_source),
        );
        if options.advisor_model.is_some() {
            betas.push(ADVISOR_BETA_HEADER.to_string());
        }
        let tool_search_header =
            tool_search_enabled.then(|| get_tool_search_beta_header().to_string());
        if let Some(header) = tool_search_header.as_ref() {
            if crate::utils::model::providers::get_api_provider()
                != crate::utils::model::providers::ApiProvider::Bedrock
                && !betas.contains(header)
            {
                betas.push(header.clone());
            }
        }
        if should_use_global_cache_scope()
            && !betas.contains(&PROMPT_CACHING_SCOPE_BETA_HEADER.to_string())
        {
            betas.push(PROMPT_CACHING_SCOPE_BETA_HEADER.to_string());
        }
        SdkRequestBetaCapture {
            emit_betas: !betas.is_empty(),
            betas,
            tool_search_header,
            original_model: options.model.clone(),
        }
    };
    let SdkMessageCreatePlan {
        mut params,
        private_body_overrides,
    } = build_sdk_message_create_plan(messages, system_prompt, thinking_config, &[], options)?;
    let mut request_options = build_sdk_message_request_options(
        messages,
        thinking_config,
        options,
        &beta_capture,
        Some(&mut params),
        anthropic_sdk::RequestOptions::default(),
    )?;
    apply_sdk_private_body_overrides(&mut request_options, &private_body_overrides);
    // Maps to CC `anthropic.beta.messages.create({ ...params, stream: true })`.
    let response = client
        .beta()
        .messages()
        .create_stream_with_response_and_options(&params, Some(&request_options))
        .await?;
    crate::services::claude_ai_limits::extract_quota_status_from_headers(
        &response.response.headers,
    );
    let mut stream = response.data;
    let mut blocks: HashMap<usize, ActiveClaudeStreamBlock> = HashMap::new();
    let mut items = Vec::new();

    use anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent as Event;
    use futures::StreamExt;
    while let Some(event) = stream.next().await {
        match event? {
            Event::ContentBlockStart {
                content_block,
                index,
                ..
            } => {
                blocks.insert(index, ActiveClaudeStreamBlock::started(content_block));
            }
            Event::ContentBlockDelta { delta, index, .. } => {
                if let Some(block) = blocks.get_mut(&index) {
                    block.push_delta(delta)?;
                }
            }
            Event::ContentBlockStop { index, .. } => {
                if let Some(mut block) = blocks.remove(&index) {
                    block.normalize_api_content(
                        &[],
                        options.agent_id.as_ref().map(|id| id.0.as_str()),
                    )?;
                    if let Some(item) = block.into_item() {
                        items.push(item);
                    }
                }
            }
            _ => {}
        }
    }

    Ok(items)
}

fn stream_item_for_delta(
    delta: &anthropic_sdk::resources::beta::messages::BetaContentBlockDelta,
) -> Option<ClaudeStreamItem> {
    use anthropic_sdk::resources::beta::messages::BetaContentBlockDelta as Delta;
    match delta {
        Delta::TextDelta { text, .. } if !text.is_empty() => {
            Some(ClaudeStreamItem::Text(text.clone().into()))
        }
        Delta::ThinkingDelta { thinking, .. } if !thinking.is_empty() => {
            // Preview-only; signature arrives via SignatureDelta on the active
            // block and is attached at content_block_stop.
            Some(ClaudeStreamItem::Thinking(
                crate::types::message::ThinkingBlockParam::new(thinking.clone(), ""),
            ))
        }
        _ => None,
    }
}

#[derive(Debug)]
enum ActiveClaudeStreamBlock {
    Text(crate::types::message::TextBlockParam),
    Thinking(crate::types::message::ThinkingBlockParam),
    RedactedThinking(String),
    ToolUse {
        id: String,
        name: String,
        input_json: String,
        is_server: bool,
    },
    WebSearchToolResult {
        tool_use_id: String,
        content: JsonValue,
    },
    /// A block CC keeps as it came (`claude.ts:2041-2048`, the `default`
    /// arm): a beta block the port has no assistant content for
    /// (`compaction`, `mcp_tool_use`, the code-execution and fetch results),
    /// `advisor_tool_result`, and a type the SDK's union does not list. CC
    /// yields it as an assistant of its own; leaving one out also moves the
    /// `message_delta` write-back (stop reason, usage) to the assistant
    /// before it, and a response of nothing else leaves no assistant at all.
    Raw(JsonValue),
}

impl ActiveClaudeStreamBlock {
    /// A whole block, as a non-streaming response carries it.
    fn from_content_block(
        block: anthropic_sdk::resources::beta::messages::BetaContentBlock,
    ) -> Self {
        use anthropic_sdk::resources::beta::messages::BetaContentBlock as Block;
        match block {
            // CC keeps the block as it came: its `citations` (`null` too)
            // and any key the SDK's type does not declare.
            Block::Text {
                text,
                citations,
                additional_properties,
            } => {
                let mut rest = serde_json::Map::new();
                if !citations.is_unset() {
                    rest.insert(
                        "citations".to_string(),
                        serde_json::to_value(&citations).unwrap_or(JsonValue::Null),
                    );
                }
                rest.extend(additional_properties);
                Self::Text(crate::types::message::TextBlockParam { text, rest })
            }
            // CC keeps a whole block as it came (`normalizeContentFromAPI`'s
            // `default`): its `signature` a string, `null` or left out, and
            // any key the SDK's type does not declare.
            Block::Thinking {
                thinking,
                signature,
                additional_properties,
            } => {
                let mut rest = serde_json::Map::new();
                if !signature.is_unset() {
                    rest.insert(
                        "signature".to_string(),
                        serde_json::to_value(&signature).unwrap_or(JsonValue::Null),
                    );
                }
                rest.extend(additional_properties);
                Self::Thinking(crate::types::message::ThinkingBlockParam { thinking, rest })
            }
            Block::RedactedThinking { data, .. } => Self::RedactedThinking(data),
            Block::ToolUse {
                id, input, name, ..
            } => Self::ToolUse {
                id,
                name,
                input_json: initial_tool_input_json(input),
                is_server: false,
            },
            Block::ServerToolUse {
                id, input, name, ..
            } => Self::ToolUse {
                id,
                name: serde_json::to_value(name)
                    .ok()
                    .and_then(|name| name.as_str().map(str::to_string))
                    .unwrap_or_default(),
                input_json: initial_tool_input_json(
                    serde_json::to_value(input).unwrap_or(JsonValue::Null),
                ),
                is_server: true,
            },
            Block::WebSearchToolResult {
                content,
                tool_use_id,
                ..
            } => Self::WebSearchToolResult {
                tool_use_id,
                content: serde_json::to_value(content).unwrap_or(JsonValue::Null),
            },
            Block::Unknown(block) => Self::from_unlisted_block(block),
            other => Self::Raw(serde_json::to_value(other).unwrap_or(JsonValue::Null)),
        }
    }

    /// A block the SDK kept as received: a type its union does not list, or
    /// a listed one in a shape it does not declare. CC builds a block by its
    /// `type` whatever its shape (`claude.ts:1995-2049`), reading only what
    /// it needs; any other type is its `default` arm, kept as it came.
    fn from_unlisted_block(block: JsonValue) -> Self {
        let text = |key: &str| {
            block
                .get(key)
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string()
        };
        match block.get("type").and_then(JsonValue::as_str) {
            Some("text") => Self::Text(match block.as_object() {
                Some(object) => {
                    crate::types::message::TextBlockParam::with_block_keys(text("text"), object)
                }
                None => text("text").into(),
            }),
            Some("thinking") => Self::Thinking(match block.as_object() {
                Some(object) => crate::types::message::ThinkingBlockParam::with_block_keys(
                    text("thinking"),
                    object,
                ),
                None => crate::types::message::ThinkingBlockParam::new(text("thinking"), ""),
            }),
            // CC keeps it as it came (`default`), and every check of CC's
            // that excludes thinking reads its `type` (`claude.ts:659-661`,
            // `utils/messages.ts`); the port's checks read the variant.
            Some("redacted_thinking") => Self::RedactedThinking(text("data")),
            Some(kind @ ("tool_use" | "server_tool_use")) => Self::ToolUse {
                id: text("id"),
                name: text("name"),
                input_json: initial_tool_input_json(
                    block.get("input").cloned().unwrap_or(JsonValue::Null),
                ),
                is_server: kind == "server_tool_use",
            },
            _ => Self::Raw(block),
        }
    }

    /// Maps to CC `claude.ts:1995-2049` `content_block_start`: the fields
    /// the deltas fill start empty — text (the SDK can repeat start text in
    /// a delta), thinking and its signature, a tool's input.
    fn started(block: anthropic_sdk::resources::beta::messages::BetaContentBlock) -> Self {
        match Self::from_content_block(block) {
            // `{...part.content_block, text: ''}` (`claude.ts:2019-2028`).
            Self::Text(block) => Self::Text(crate::types::message::TextBlockParam {
                text: String::new(),
                rest: block.rest,
            }),
            // `{...part.content_block, thinking: '', signature: ''}`
            // (`claude.ts:2030-2037`): the start block's other keys kept.
            Self::Thinking(mut block) => {
                block.thinking.clear();
                block.set_signature(String::new());
                Self::Thinking(block)
            }
            Self::ToolUse {
                id,
                name,
                is_server,
                ..
            } => {
                // The SDK keeps a server tool name its union does not list
                // (`BetaServerToolName::Other`), `advisor` among them.
                if is_server && name == "advisor" {
                    // Maps to CC: `[AdvisorTool] Advisor tool called`
                    crate::utils::debug::log_for_debugging("[AdvisorTool] Advisor tool called");
                }
                Self::ToolUse {
                    id,
                    name,
                    input_json: String::new(),
                    is_server,
                }
            }
            Self::Raw(block) => {
                if block["type"] == "advisor_tool_result" {
                    // Maps to CC: `[AdvisorTool] Advisor tool result received`
                    crate::utils::debug::log_for_debugging(
                        "[AdvisorTool] Advisor tool result received",
                    );
                }
                Self::Raw(block)
            }
            other => other,
        }
    }

    /// Maps to CC `claude.ts:2050-2163` `content_block_delta`. A citations
    /// delta is CC's TODO and a compaction delta has no arm there: both
    /// change nothing. A text, thinking, signature or input JSON delta for a
    /// block of another type throws (`:2087-2160`), and the stream falls back
    /// to a non-streaming request like any streaming error — a block kept as
    /// it came is never left holding part of its content.
    fn push_delta(
        &mut self,
        delta: anthropic_sdk::resources::beta::messages::BetaContentBlockDelta,
    ) -> anyhow::Result<()> {
        use anthropic_sdk::resources::beta::messages::BetaContentBlockDelta as Delta;
        match (self, delta) {
            (Self::Text(text), Delta::TextDelta { text: delta, .. }) => {
                text.push_str(&delta);
            }
            (_, Delta::TextDelta { .. }) => anyhow::bail!("Content block is not a text block"),
            (
                Self::Thinking(block),
                Delta::ThinkingDelta {
                    thinking: delta, ..
                },
            ) => {
                block.thinking.push_str(&delta);
            }
            (
                Self::Thinking(block),
                Delta::SignatureDelta {
                    signature: delta, ..
                },
            ) => {
                // Maps to CC: `contentBlock.signature = delta.signature`
                block.set_signature(delta);
            }
            (_, Delta::ThinkingDelta { .. } | Delta::SignatureDelta { .. }) => {
                anyhow::bail!("Content block is not a thinking block")
            }
            (Self::ToolUse { input_json, .. }, Delta::InputJsonDelta { partial_json, .. }) => {
                input_json.push_str(&partial_json);
            }
            (_, Delta::InputJsonDelta { .. }) => {
                anyhow::bail!("Content block is not a input_json block")
            }
            (
                _,
                Delta::CitationsDelta { .. } | Delta::CompactionDelta { .. } | Delta::Unknown(_),
            ) => {}
        }
        Ok(())
    }

    /// L1 carrier for CC normalizeContentFromAPI([contentBlock], tools, agentId).
    /// Preserve the raw streamed JSON string until the canonical source owner parses it.
    fn normalize_api_content(
        &mut self,
        tools: &[Tool],
        agent_id: Option<&str>,
    ) -> anyhow::Result<()> {
        if let Self::ToolUse {
            id,
            name,
            input_json,
            is_server,
        } = self
        {
            let raw = serde_json::json!({
                "type": if *is_server { "server_tool_use" } else { "tool_use" },
                "id": id, "name": name, "input": input_json,
            });
            let normalized =
                crate::utils::messages::normalize_content_from_api(&[raw], tools, agent_id)
                    .map_err(anyhow::Error::msg)?;
            *input_json = serde_json::to_string(&normalized[0]["input"])?;
        }
        Ok(())
    }

    fn into_item(self) -> Option<ClaudeStreamItem> {
        match self {
            Self::Text(text) => Some(ClaudeStreamItem::Text(text)),
            // CC yields every stopped block (`claude.ts:2171-2211`): a thinking
            // block with a signature and no text goes back to the API too.
            Self::Thinking(block) => Some(ClaudeStreamItem::Thinking(block)),
            Self::RedactedThinking(data) => Some(ClaudeStreamItem::RedactedThinking(data)),
            Self::ToolUse {
                id,
                name,
                input_json,
                is_server,
            } => Some(ClaudeStreamItem::ToolUse {
                id,
                name,
                input: parse_tool_input_json(&input_json),
                is_server,
            }),
            Self::WebSearchToolResult {
                tool_use_id,
                content,
            } => Some(ClaudeStreamItem::WebSearchToolResult {
                tool_use_id,
                content,
            }),
            // An advisor result the typed shape holds has its carrier, as the
            // transcript reads it (`conversation.rs`); CC renders it
            // (`Message.tsx:467`).
            Self::Raw(block) if block["type"] == "advisor_tool_result" => Some(
                match crate::types::message::AssistantContent::from_advisor_block(&block) {
                    crate::types::message::AssistantContent::Advisor {
                        tool_use_id,
                        content,
                    } => ClaudeStreamItem::Advisor {
                        tool_use_id: tool_use_id.0,
                        content,
                    },
                    _ => ClaudeStreamItem::Raw(block),
                },
            ),
            // CC yields it as an assistant of its own, as it came.
            Self::Raw(block) => Some(ClaudeStreamItem::Raw(block)),
        }
    }
}

fn initial_tool_input_json(input: JsonValue) -> String {
    if input.as_object().is_some_and(|object| object.is_empty()) || input.is_null() {
        String::new()
    } else {
        serde_json::to_string(&input).unwrap_or_default()
    }
}

fn parse_tool_input_json(input_json: &str) -> JsonValue {
    let trimmed = input_json.trim();
    if trimmed.is_empty() {
        return JsonValue::Object(serde_json::Map::new());
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| JsonValue::String(trimmed.to_string()))
}

fn claude_stream_item_to_assistant_content(
    item: ClaudeStreamItem,
) -> Option<crate::types::message::AssistantContent> {
    match item {
        ClaudeStreamItem::Text(text) => {
            Some(crate::types::message::AssistantContent::Text(text.into()))
        }
        ClaudeStreamItem::Thinking(block) => {
            Some(crate::types::message::AssistantContent::Thinking(block))
        }
        ClaudeStreamItem::RedactedThinking(data) => {
            Some(crate::types::message::AssistantContent::RedactedThinking { data })
        }
        ClaudeStreamItem::ToolUse {
            id,
            name,
            input,
            is_server,
        } => {
            let block = crate::types::message::ToolUseBlock {
                id: crate::types::ids::ToolUseId(id),
                name,
                input,
            };
            if is_server {
                Some(crate::types::message::AssistantContent::ServerToolUse(
                    block,
                ))
            } else {
                Some(crate::types::message::AssistantContent::ToolUse(block))
            }
        }
        ClaudeStreamItem::WebSearchToolResult {
            tool_use_id,
            content,
        } => Some(
            crate::types::message::AssistantContent::WebSearchToolResult {
                tool_use_id: crate::types::ids::ToolUseId(tool_use_id),
                content,
            },
        ),
        ClaudeStreamItem::Advisor {
            tool_use_id,
            content,
        } => Some(crate::types::message::AssistantContent::Advisor {
            tool_use_id: crate::types::ids::ToolUseId(tool_use_id),
            content,
        }),
        ClaudeStreamItem::Raw(block) => Some(crate::types::message::AssistantContent::Raw(block)),
    }
}

// ---------------------------------------------------------------------------
// queryModelWithoutStreaming
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:709-750
///
/// Wraps queryModel async generator, collecting into a single AssistantMessage.
/// Consumes the stream and returns the final message.
///
pub async fn query_model_without_streaming(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
) -> anyhow::Result<AssistantMessage> {
    // CC `queryModelWithoutStreaming(...)` consumes the streaming queryModel
    // generator and returns the final typed AssistantMessage. Keep SDK request
    // assembly in `query_model_with_streaming(...)` and only collect here.
    let mut stream =
        query_model_with_streaming(messages, system_prompt, thinking_config, tools, options)
            .await?;
    collect_query_model_stream_to_final_assistant(&mut stream, options.abort_signal.as_ref()).await
}

async fn collect_query_model_stream_to_final_assistant(
    stream: &mut tokio::sync::mpsc::Receiver<QueryModelStreamItem>,
    signal: Option<&anthropic_sdk::AbortSignal>,
) -> anyhow::Result<AssistantMessage> {
    let mut final_assistant = None;
    let mut last_error = None;
    while let Some(item) = stream.recv().await {
        match item {
            QueryModelStreamItem::Assistant(message) => {
                final_assistant = Some(message);
            }
            QueryModelStreamItem::SystemError(error) => {
                last_error = Some(error);
            }
            QueryModelStreamItem::ModelFallback {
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
            QueryModelStreamItem::AssistantDelta { stop_reason, usage } => {
                if let Some(assistant) = final_assistant.as_mut() {
                    assistant.stop_reason = stop_reason;
                    assistant.usage = usage;
                }
            }
            // Retry heartbeats are non-terminal notifications; a non-streaming
            // collector waits for the final assistant (CC `returnValue(...)`
            // drains the generator, discarding yields).
            QueryModelStreamItem::SystemApiError(_)
            | QueryModelStreamItem::Stream(_)
            | QueryModelStreamItem::Content(_)
            | QueryModelStreamItem::CompletedContent(_)
            | QueryModelStreamItem::StreamingFallback => {}
        }
    }

    if let Some(message) = final_assistant {
        return Ok(message);
    }
    if let Some(error) = last_error {
        return Err(match error.error_details {
            Some(details) => anyhow::anyhow!(
                "queryModelWithoutStreaming failed: {} ({details})",
                error.content
            ),
            None => anyhow::anyhow!("queryModelWithoutStreaming failed: {}", error.content),
        });
    }
    // CC `claude.ts:741-746`: a user abort yields nothing, so an empty
    // stream on an aborted signal is the abort itself.
    if signal.is_some_and(anthropic_sdk::AbortSignal::is_aborted) {
        return Err(anyhow::Error::new(anthropic_sdk::ApiError::UserAbort {
            message: "Request was aborted.".to_string(),
        }));
    }
    Err(anyhow::anyhow!(
        "queryModelWithoutStreaming ended without an AssistantMessage"
    ))
}

// ---------------------------------------------------------------------------
// queryModelWithStreaming
// ---------------------------------------------------------------------------

/// Convenience production stream opener for the REPL query actor.
/// Maps to the `query.ts -> deps.callModel(...) -> claude.ts#queryModelWithStreaming(...)`
/// API boundary while keeping SDK/request assembly in `services/api/claude.rs`.
///
/// Official `query.ts` supplies `fallbackModel` from `toolUseContext.options`;
/// this helper has no context, so it does not re-scan argv.
pub async fn open_model_stream_with_context(
    model_messages: &[Message],
    permission_context: &crate::tool::ToolPermissionContext,
    query_source: &str,
) -> anyhow::Result<tokio::sync::mpsc::Receiver<QueryModelStreamItem>> {
    let model = get_main_loop_model();
    let mut options = Options::new(model, query_source.to_string());
    options.query_source = query_source.to_string();
    // CC `Options.getToolPermissionContext` (claude.ts:677) — resolved snapshot.
    options.tool_permission_context = Some(permission_context.clone());
    let system_context = std::collections::BTreeMap::new();
    let system_prompt: SystemPrompt =
        crate::utils::api::append_system_context(&[], &system_context);
    let tools = crate::tools::get_tools(permission_context);
    let settings = crate::utils::settings::get_initial_settings();
    let thinking_config = production_thinking_config_from_env_and_settings(&settings);
    query_model_with_streaming(
        model_messages,
        &system_prompt,
        &thinking_config,
        &tools,
        &options,
    )
    .await
}

/// Maps to: CC services/api/claude.ts:752-780
///
/// Async generator yielding stream events. Returns a receiver that yields
/// StreamEvent, AssistantMessage, or SystemApiErrorMessage values.
///
/// In CC this is an async generator (`async function*`). In Rust we return
/// a tokio mpsc Receiver. The caller consumes items from the receiver.
///
/// The caller holds a generator before any request is sent, so the receiver
/// comes back before the first attempt: retry messages reach it while the
/// stream is still being opened (`claude.ts:1848-1856`), and an open that
/// fails for good arrives as an item, not as an `Err` (`:2598-2807`).
pub async fn query_model_with_streaming(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
) -> anyhow::Result<tokio::sync::mpsc::Receiver<QueryModelStreamItem>> {
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    // Maps to CC `services/api/claude.ts:1057-1230,1380`
    // `queryModelWithStreaming`: capture base betas/useBetas before Tool
    // projection and retry-local `paramsFromContext` invocations.
    let beta_capture = {
        // Maps to CC `claude.ts:1120-1236`: the tool-search gate reads the
        // `tools` PARAMETER. `options.mcpTools` has no reader in CC, and the
        // chain that used to be here re-added the raw (non-deny-filtered) MCP
        // set on top of the assembled pool.
        let request_tools = tools;
        let mut tool_search_enabled = crate::utils::tool_search::is_tool_search_enabled_for_request(
            &options.model,
            request_tools,
        );
        let deferred_tool_names = if tool_search_enabled {
            request_tools
                .iter()
                .filter(|tool| crate::tools::tool_search_tool::prompt::is_deferred_tool(tool))
                .map(|tool| tool.name.clone())
                .collect::<std::collections::BTreeSet<_>>()
        } else {
            std::collections::BTreeSet::new()
        };
        if tool_search_enabled
            && deferred_tool_names.is_empty()
            && !options.has_pending_mcp_servers.unwrap_or(false)
        {
            tool_search_enabled = false;
        }

        let mut betas = get_merged_betas(
            &options.model,
            is_agentic_query_source(&options.query_source),
        );
        // CC has no includes guard for this source-position Advisor append.
        if options.advisor_model.is_some() {
            betas.push(ADVISOR_BETA_HEADER.to_string());
        }
        let tool_search_header =
            tool_search_enabled.then(|| get_tool_search_beta_header().to_string());
        if let Some(header) = tool_search_header.as_ref() {
            if crate::utils::model::providers::get_api_provider()
                != crate::utils::model::providers::ApiProvider::Bedrock
                && !betas.contains(header)
            {
                betas.push(header.clone());
            }
        }
        if should_use_global_cache_scope()
            && !betas.contains(&PROMPT_CACHING_SCOPE_BETA_HEADER.to_string())
        {
            betas.push(PROMPT_CACHING_SCOPE_BETA_HEADER.to_string());
        }
        SdkRequestBetaCapture {
            emit_betas: !betas.is_empty(),
            betas,
            tool_search_header,
            original_model: options.model.clone(),
        }
    };
    let messages = messages.to_vec();
    let system_prompt = system_prompt.clone();
    let thinking_config = thinking_config.clone();
    let tools = tools.to_vec();
    let options = options.clone();

    let consumer = tx.clone();
    let query_model = async move {
        let previous_request_id = get_previous_request_id_from_messages(&messages);
        // CC `claude.ts:1057-1061`: an application inference profile on
        // Bedrock is priced as the model behind it; a failed lookup is the
        // profile itself.
        let resolved_model = if crate::utils::model::providers::get_api_provider()
            == crate::utils::model::providers::ApiProvider::Bedrock
            && options.model.contains("application-inference-profile")
        {
            crate::utils::model::bedrock::get_inference_profile_backing_model(&options.model)
                .await
                .unwrap_or_else(|| options.model.clone())
        } else {
            options.model.clone()
        };
        let permission_mode = options.tool_permission_context.as_ref().map(|context| {
            crate::utils::permissions::permission_mode::permission_mode_internal_name(context.mode)
        });
        // `:1398-1403`.
        let is_fast_mode = crate::utils::fast_mode::is_fast_mode_enabled()
            && crate::utils::fast_mode::is_fast_mode_available()
            && !crate::utils::fast_mode::is_fast_mode_cooldown()
            && crate::utils::fast_mode::is_fast_mode_supported_by_model(Some(&options.model))
            && options.fast_mode.unwrap_or(false);
        // `:1505-1506`: the request's start before its retries.
        let start_including_retries = std::time::Instant::now();
        let attempt_locals = std::sync::Arc::new(std::sync::Mutex::new(AttemptLocals {
            start: start_including_retries,
            attempt_number: 0,
            is_fast_mode_request: is_fast_mode,
            client_request_id: None,
            stream_request_id: None,
            stream_response_headers: None,
        }));
        let mut stream_locals = StreamLocals::new();
        // `withRetry`'s `fastMode` (`:1842`, `:2557`, `:2656`).
        let retry_fast_mode =
            crate::utils::fast_mode::is_fast_mode_enabled().then_some(is_fast_mode);
        // `lastRequestBetas` (`:1536`, `:1697`), which every `paramsFromContext`
        // evaluation sets. The attempts' evaluations give the betas this one
        // does: their retry context changes only the max-token override and
        // the fast-mode flag, and the port's betas read neither (it sends no
        // fast-mode beta).
        let mut last_request_betas: Vec<String> = Vec::new();
        // `:1735-1760`: the request about to be sent, read off one
        // `paramsFromContext` evaluation without a retry context. The message
        // count is the query's: the port normalizes inside each attempt's
        // request build, not once before the retries. `params_from_context`
        // has no failing branch (CC's throw here would leave `queryModel`
        // outside its `try`, unlogged).
        if let Ok(plan) = params_from_context(&messages, &thinking_config, &options, &beta_capture)
        {
            let max_tokens = options
                .max_output_tokens_override
                .unwrap_or_else(|| get_max_output_tokens_for_model(&options.model));
            let thinking_type =
                match local_thinking_config_to_sdk(&thinking_config, &options.model, max_tokens) {
                    anthropic_sdk::resources::messages::ThinkingConfig::Disabled => "disabled",
                    anthropic_sdk::resources::messages::ThinkingConfig::Enabled { .. } => "enabled",
                    anthropic_sdk::resources::messages::ThinkingConfig::Adaptive => "adaptive",
                };
            super::logging::log_api_query(super::logging::LogApiQueryParams {
                model: &options.model,
                messages_length: messages.len(),
                temperature: options.temperature_override.unwrap_or(1.0),
                betas: if plan.emit_betas { &plan.betas } else { &[] },
                permission_mode,
                query_source: &options.query_source,
                thinking_type,
                effort_value: plan
                    .output_config
                    .get("effort")
                    .and_then(JsonValue::as_str)
                    .map(str::to_string),
                fast_mode: is_fast_mode,
                previous_request_id: previous_request_id.as_deref(),
            });
            last_request_betas = plan.betas;
        }
        // The outer catch's `extractQuotaStatusFromError` and `logAPIError`
        // (`:2709-2736`, `:2764-2792`), which every failure reaches — a user
        // abort included, logged before it returns. The model fallback signal
        // never gets here: callers rethrow it first (`:2603-2605`,
        // `:2692-2694`). A `CannotRetryError` stands for its `originalError`
        // under its `retryContext.model`.
        let log_error = |error: &anyhow::Error, did_fall_back_to_non_streaming: bool| {
            let attempt = attempt_locals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let (info, error_model) =
                match error.downcast_ref::<crate::services::api::with_retry::CannotRetryError>() {
                    Some(cannot_retry) => (
                        cannot_retry.original_error.api_error_info(),
                        cannot_retry.retry_context.model.as_str(),
                    ),
                    None => (
                        super::errors::ApiErrorInfo::from_error(error),
                        options.model.as_str(),
                    ),
                };
            // `if (error instanceof APIError)`: only a 429 moves the state.
            crate::services::claude_ai_limits::extract_quota_status_from_error(
                info.status(),
                info.headers(),
            );
            // `streamRequestId || error.requestID || error.error.request_id`.
            let request_id = attempt
                .stream_request_id
                .clone()
                .filter(|id| !id.is_empty())
                .or_else(|| info.header("request-id").map(str::to_string))
                .or_else(|| match &info {
                    super::errors::ApiErrorInfo::Http { body, .. } => body
                        .as_ref()
                        .and_then(|body| body.get("request_id"))
                        .and_then(JsonValue::as_str)
                        .map(str::to_string),
                    _ => None,
                });
            super::logging::log_api_error(super::logging::LogApiErrorParams {
                error: &info,
                model: error_model,
                message_count: messages.len(),
                duration_ms: attempt.start.elapsed().as_millis() as u64,
                duration_ms_including_retries: start_including_retries.elapsed().as_millis() as u64,
                attempt: attempt.attempt_number,
                request_id,
                client_request_id: attempt.client_request_id.as_deref(),
                did_fall_back_to_non_streaming,
                query_source: Some(&options.query_source),
                fast_mode: attempt.is_fast_mode_request,
                previous_request_id: previous_request_id.as_deref(),
            });
        };
        // `:2852-2885`, once the stream or a fallback finished.
        let log_success = |stream_locals: &StreamLocals, did_fall_back_to_non_streaming: bool| {
            let attempt = attempt_locals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            // `newMessages[0]?.message.model ?? partialMessage?.model ??
            // options.model`.
            let model = stream_locals
                .first_message_model
                .as_deref()
                .or(stream_locals.partial_message_model.as_deref())
                .unwrap_or(&options.model);
            super::logging::log_api_success_and_duration(
                super::logging::LogApiSuccessAndDurationParams {
                    model,
                    pre_normalized_model: &options.model,
                    start: attempt.start,
                    start_including_retries,
                    ttft_ms: Some(stream_locals.ttft_ms),
                    usage: &stream_locals.usage,
                    attempt: attempt.attempt_number,
                    message_count: messages.len(),
                    request_id: attempt.stream_request_id,
                    stop_reason: stream_locals.stop_reason.clone(),
                    did_fall_back_to_non_streaming,
                    query_source: &options.query_source,
                    cost_usd: stream_locals.cost_usd,
                    permission_mode,
                    fast_mode: attempt.is_fast_mode_request,
                    previous_request_id: previous_request_id.as_deref(),
                    betas: &last_request_betas,
                },
            );
        };
        let on_fallback_attempt = |attempt: u32| {
            attempt_locals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .attempt_number = attempt;
        };

        let (stream, max_output_tokens) = match open_sdk_message_stream_with_retry(
            &messages,
            &system_prompt,
            &thinking_config,
            &tools,
            &options,
            &beta_capture,
            retry_fast_mode,
            attempt_locals.clone(),
            tx.clone(),
        )
        .await
        {
            Ok(opened) => opened,
            // CC `claude.ts:2607-2618`: a 404 at stream creation falls back to
            // non-streaming. Unlike the mid-stream fallback, this branch does
            // not read `disableFallback`.
            Err(error) if should_fallback_stream_creation_error_to_non_streaming(&error) => {
                crate::utils::debug::log_for_debugging_with_level(
                    "Streaming endpoint returned 404, falling back to non-streaming mode",
                    crate::utils::debug::DebugLogLevel::Warn,
                );
                let _ = tx.send(QueryModelStreamItem::StreamingFallback).await;
                // `:2650-2660`: neither `initialConsecutive529Errors` nor
                // `querySource` in this branch's retry options. No stream
                // opened, so no `streamRequestId` either.
                match execute_non_streaming_fallback_to_assistant(
                    &messages,
                    &system_prompt,
                    &thinking_config,
                    &tools,
                    &options,
                    &beta_capture,
                    retry_fast_mode,
                    None,
                    None,
                    None,
                    on_fallback_attempt,
                    tx.clone(),
                )
                .await
                {
                    Ok(fallback) => {
                        if yield_non_streaming_fallback_message(
                            &tx,
                            fallback,
                            &resolved_model,
                            &options,
                            &mut stream_locals,
                        )
                        .await
                        {
                            log_success(&stream_locals, true);
                        }
                    }
                    Err(error) => {
                        // `:2692-2694`: the model fallback signal is rethrown
                        // before anything is logged.
                        if !is_fallback_triggered(&error) {
                            crate::utils::debug::log_for_debugging_with_level(
                                &format!("Non-streaming fallback also failed: {error}"),
                                crate::utils::debug::DebugLogLevel::Error,
                            );
                            log_error(&error, true);
                        }
                        yield_error_from_retry(&tx, error, &options).await;
                    }
                }
                return;
            }
            // `:2603-2605`: rethrown to `query.ts` before the outer catch logs.
            Err(error) if is_fallback_triggered(&error) => {
                yield_error_from_retry(&tx, error, &options).await;
                return;
            }
            Err(error) => {
                // CC `claude.ts:2752`: `Error in API request: …`.
                crate::utils::debug::log_for_debugging_with_level(
                    &format!("Error in API request: {error}"),
                    crate::utils::debug::DebugLogLevel::Error,
                );
                log_error(&error, false);
                yield_error_from_retry(&tx, error, &options).await;
                return;
            }
        };

        let (attempt_start, stream_request_id) = {
            let locals = attempt_locals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (locals.start, locals.stream_request_id.clone())
        };
        let error = match drain_sdk_message_stream_to_channel(
            stream,
            &tools,
            &options,
            &resolved_model,
            attempt_start,
            stream_request_id.as_deref(),
            max_output_tokens,
            &mut stream_locals,
            tx.clone(),
        )
        .await
        {
            Ok(true) => {
                // `:2394-2401`: the finished stream's headers update the quota
                // state.
                let headers = attempt_locals
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .stream_response_headers
                    .take();
                if let Some(headers) = headers {
                    crate::services::claude_ai_limits::extract_quota_status_from_headers(&headers);
                }
                log_success(&stream_locals, false);
                return;
            }
            // The consumer stopped pulling: CC's generator never resumes.
            Ok(false) => return,
            Err(error) => error,
        };
        // Maps to CC `queryModel` (~2434-2441, ~2794-2798):
        // `streamingError instanceof APIUserAbortError` && `signal.aborted`
        // → rethrown, logged in the outer catch, and no assistant/system
        // error is yielded. Interruption UI is owned by query.ts / REPL.
        let signal_aborted = options
            .abort_signal
            .as_ref()
            .is_some_and(anthropic_sdk::AbortSignal::is_aborted);
        if crate::utils::errors::is_abort_error(&error) {
            if signal_aborted {
                crate::utils::debug::log_for_debugging(&format!(
                    "Streaming aborted by user: {error}"
                ));
                // `:2752`: the outer catch's line, then its log.
                crate::utils::debug::log_for_debugging_with_level(
                    &format!("Error in API request: {error}"),
                    crate::utils::debug::DebugLogLevel::Error,
                );
                log_error(&error, false);
                return;
            }
            // CC `claude.ts:2452-2461`: an abort the signal did not ask
            // for is the SDK's own timeout, rethrown as a timeout error
            // past the fallback into the outer catch.
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Streaming timeout (SDK abort): {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            let timeout = anyhow::Error::new(anthropic_sdk::ApiError::ConnectionTimeout {
                message: "Request timed out".to_string(),
            });
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Error in API request: {timeout}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            log_error(&timeout, false);
            yield_error_from_retry(&tx, timeout, &options).await;
            return;
        }

        // CC `claude.ts:2476-2502`: rethrown into the outer catch.
        if is_non_streaming_fallback_disabled() {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Error streaming (non-streaming fallback disabled): {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Error in API request: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            log_error(&error, false);
            yield_error_from_retry(&tx, error, &options).await;
            return;
        }
        crate::utils::debug::log_for_debugging_with_level(
            &format!("Error streaming, falling back to non-streaming mode: {error}"),
            crate::utils::debug::DebugLogLevel::Error,
        );

        // Maps to CC `queryModel(...)` catch around the raw stream drain:
        // notify `query.ts`/`query_loop(...)` that partial streamed rows
        // must be discarded, then recover by issuing an equivalent
        // non-streaming request through `executeNonStreamingRequest(...)`.
        let initial_consecutive_529_errors = if stream_error_is_529(&error) {
            Some(1)
        } else {
            None
        };
        let _ = tx.send(QueryModelStreamItem::StreamingFallback).await;
        match execute_non_streaming_fallback_to_assistant(
            &messages,
            &system_prompt,
            &thinking_config,
            &tools,
            &options,
            &beta_capture,
            retry_fast_mode,
            initial_consecutive_529_errors,
            Some(&options.query_source),
            stream_request_id.clone(),
            on_fallback_attempt,
            tx.clone(),
        )
        .await
        {
            Ok(fallback) => {
                if yield_non_streaming_fallback_message(
                    &tx,
                    fallback,
                    &resolved_model,
                    &options,
                    &mut stream_locals,
                )
                .await
                {
                    log_success(&stream_locals, true);
                }
            }
            // CC `claude.ts:2551` sits inside the streaming catch, so a
            // failure here lands in the outer catch, which rethrows the model
            // fallback signal first (`:2603-2605`).
            Err(error) => {
                if !is_fallback_triggered(&error) {
                    crate::utils::debug::log_for_debugging_with_level(
                        &format!("Error in API request: {error}"),
                        crate::utils::debug::DebugLogLevel::Error,
                    );
                    log_error(&error, true);
                }
                yield_error_from_retry(&tx, error, &options).await;
            }
        }
    };
    // CC's caller drives the generator: once it stops pulling, the generator
    // never resumes past its pending `await`, so the retry loop and any open
    // request end with it. A dropped receiver is that stop here.
    tokio::spawn(
        crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async move {
            tokio::select! {
                biased;
                () = consumer.closed() => {}
                () = query_model => {}
            }
        }),
    );

    Ok(rx)
}

/// Maps to: CC `claude.ts:2598-2807`, the tail every path into the outer
/// `catch (errorFromRetry)` shares: `FallbackTriggeredError` goes on to
/// `query.ts` for the model switch (`:2603-2605`, `:2692-2694`); a user abort
/// yields nothing (`:2738-2741`, `:2794-2799`); anything else is yielded as
/// the turn's API error (`:2743-2746`, `:2801-2804`).
async fn yield_error_from_retry(
    tx: &tokio::sync::mpsc::Sender<QueryModelStreamItem>,
    error: anyhow::Error,
    options: &Options,
) {
    if let Some(item) = model_fallback_stream_item_from_error(&error) {
        let _ = tx.send(item).await;
        return;
    }
    if crate::utils::errors::is_abort_error(&error)
        || options
            .abort_signal
            .as_ref()
            .is_some_and(anthropic_sdk::AbortSignal::is_aborted)
    {
        return;
    }
    let _ = tx
        .send(QueryModelStreamItem::SystemError(
            system_api_error_message_from_error(&error, &options.model),
        ))
        .await;
}

/// The provider dispatch's boxed event stream
/// ([`crate::services::api::client::BetaMessageEventStream`]): SSE for the
/// core, Vertex and Foundry, Smithy EventStream for Bedrock.
type SdkMessageStream = crate::services::api::client::BetaMessageEventStream;

async fn open_sdk_message_stream_with_retry(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
    beta_capture: &SdkRequestBetaCapture,
    fast_mode: Option<bool>,
    attempt_locals: std::sync::Arc<std::sync::Mutex<AttemptLocals>>,
    tx: tokio::sync::mpsc::Sender<QueryModelStreamItem>,
) -> anyhow::Result<(SdkMessageStream, i64)> {
    // The `i64` is CC's `maxOutputTokens = params.max_tokens` (`claude.ts:
    // 1800`) for the attempt that opened the stream, retry-context override
    // included; the drain's max_tokens message reports it.
    // Maps to CC `queryModelWithStreaming(...)` wrapping raw stream creation in
    // `withRetry(...)` with SDK auto-retry disabled. A
    // `FallbackTriggeredError` stays an `Err` here and reaches
    // `query.ts`/`query_loop(...)` as `ModelFallback`, so the query loop owns
    // the model switch and signature stripping.
    // Maps to CC `queryModel` (`claude.ts:1848-1856`): drive the withRetry
    // generator and re-yield every non-stream value — the yielded
    // `SystemAPIErrorMessage` itself — into the
    // `StreamEvent | AssistantMessage | SystemAPIErrorMessage` union
    // (`claude.ts:1025`). No conversion: the message `withRetry` built via
    // `createSystemAPIErrorMessage` (utils/messages.ts:4585-4603) is the value.
    let (heartbeat_tx, mut heartbeat_rx) = tokio::sync::mpsc::channel(32);
    let heartbeat_forward_tx = tx.clone();
    let heartbeat_forward = tokio::spawn(async move {
        while let Some(heartbeat) = heartbeat_rx.recv().await {
            if heartbeat_forward_tx
                .send(QueryModelStreamItem::SystemApiError(heartbeat))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    // CC captures base betas/useBetas before Tool projection and reuses that
    // immutable base for every paramsFromContext retry.
    let beta_capture_for_operation = beta_capture.clone();
    let messages_for_operation = messages.to_vec();
    let system_prompt_for_operation = system_prompt.clone();
    let tools_for_operation = tools.to_vec();
    let options_for_operation = options.clone();
    let options_for_retry = options.clone();
    let thinking_config_for_retry = thinking_config.clone();

    let request_trace = super::api_trace::ApiTrace::new(1);
    super::api_trace::set_current_trace(Some(request_trace.clone()));

    let result = crate::services::api::with_retry::with_retry(
        || async { Ok(()) },
        move |attempt, retry_context| {
            let messages = messages_for_operation.clone();
            let system_prompt = system_prompt_for_operation.clone();
            let tools = tools_for_operation.clone();
            let base_options = options_for_operation.clone();
            let beta_capture = beta_capture_for_operation.clone();
            let attempt_trace = request_trace.with_attempt(attempt);
            let attempt_locals = attempt_locals.clone();
            async move {
                super::api_trace::set_current_trace(Some(attempt_trace.clone()));
                let attempt_options =
                    streaming_attempt_options_from_retry_context(&base_options, &retry_context);
                let client =
                    super::client::get_anthropic_client(super::client::GetAnthropicClientOptions {
                        api_key: None,
                        max_retries: 0,
                        model: Some(attempt_options.model.clone()),
                        source: Some(attempt_options.query_source.clone()),
                    })
                    .await
                    .map_err(crate::services::api::with_retry::RetryableError::Other)?
                    .build()
                    .map_err(|error| {
                        crate::services::api::with_retry::RetryableError::Other(anyhow::Error::new(
                            error,
                        ))
                    })?;
                // CC `claude.ts:1785-1790`: the callback runs once the client
                // exists, so a failed client build leaves the previous
                // attempt's values in place.
                {
                    let mut locals = attempt_locals
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    locals.attempt_number = attempt;
                    locals.is_fast_mode_request = retry_context.fast_mode.unwrap_or(false);
                    locals.start = std::time::Instant::now();
                }
                let SdkMessageCreatePlan {
                    mut params,
                    private_body_overrides,
                } = build_sdk_message_create_plan(
                    &messages,
                    &system_prompt,
                    &retry_context.thinking_config,
                    &tools,
                    &attempt_options,
                )
                .map_err(crate::services::api::with_retry::RetryableError::Other)?;
                let mut request_options = build_sdk_message_request_options(
                    &messages,
                    &retry_context.thinking_config,
                    &attempt_options,
                    &beta_capture,
                    Some(&mut params),
                    anthropic_sdk::RequestOptions {
                        max_retries: Some(0),
                        ..Default::default()
                    },
                )
                .map_err(crate::services::api::with_retry::RetryableError::Other)?;
                apply_sdk_private_body_overrides(&mut request_options, &private_body_overrides);
                let message_count = private_body_overrides
                    .messages
                    .as_ref()
                    .and_then(JsonValue::as_array)
                    .map_or(0, Vec::len);

                // CC `claude.ts:1810-1830`: a client request id the error log
                // can name even when a timeout leaves no server id;
                // first-party only.
                let client_request_id = (crate::utils::model::providers::get_api_provider()
                    == crate::utils::model::providers::ApiProvider::FirstParty
                    && crate::utils::model::providers::is_first_party_anthropic_base_url())
                .then(|| uuid::Uuid::new_v4().to_string());
                if let Some(id) = client_request_id.as_ref() {
                    request_options
                        .headers
                        .get_or_insert_with(Default::default)
                        .insert(
                            super::client::CLIENT_REQUEST_ID_HEADER.to_string(),
                            Some(id.clone()),
                        );
                }
                attempt_locals
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .client_request_id = client_request_id;

                let response = client
                    .beta()
                    .messages()
                    .create_stream_with_response_and_options(&params, Some(&request_options))
                    .await
                    .map_err(sdk_api_error_to_retryable)?;
                // `streamRequestId = result.request_id; streamResponse =
                // result.response` (`:1834-1835`); the quota state reads the
                // headers once the stream has finished (`:2398-2401`).
                {
                    let mut locals = attempt_locals
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    locals.stream_request_id = response.request_id.clone();
                    locals.stream_response_headers = Some(response.response.headers.clone());
                }
                let stream = response.data;
                super::api_trace::emit(
                    &attempt_trace,
                    "http_sent",
                    serde_json::json!({
                        "model": attempt_options.model,
                        "stream": true,
                        "message_count": message_count,
                    }),
                );
                Ok((stream, params.max_tokens))
            }
        },
        crate::services::api::with_retry::RetryOptions {
            max_retries: None,
            model: options_for_retry.model.clone(),
            fallback_model: options_for_retry.fallback_model.clone(),
            thinking_config: thinking_config_for_retry,
            // CC `claude.ts:1842`: `...(isFastModeEnabled() ? { fastMode:
            // isFastMode } : false)`, the computed value, not the request's
            // own flag.
            fast_mode,
            // Maps to CC `withRetry({ signal })` — same AbortSignal as fetch.
            abort_rx: options_for_retry
                .abort_signal
                .as_ref()
                .map(anthropic_sdk::AbortSignal::watch_receiver),
            query_source: Some(retry_query_source_from_api_source(
                &options_for_retry.query_source,
            )),
            initial_consecutive_529_errors: None,
        },
        heartbeat_tx,
    )
    .await;
    // `withRetry` dropped its sender on return; draining the forwarder puts
    // every retry message ahead of whatever the caller yields next, as CC's
    // single `generator.next()` loop does.
    let _ = heartbeat_forward.await;

    result.map_err(with_retry_error_to_anyhow)
}

fn streaming_attempt_options_from_retry_context(
    options: &Options,
    retry_context: &crate::services::api::with_retry::RetryContext,
) -> Options {
    // Maps to CC `paramsFromContext(context)` inside
    // `queryModelWithStreaming(...)`: retry attempts use the retry context's
    // current model and max-token override before creating the raw stream.
    let mut attempt_options = options.clone();
    attempt_options.model = retry_context.model.clone();
    if let Some(max_tokens_override) = retry_context.max_tokens_override {
        attempt_options.max_output_tokens_override =
            Some(max_tokens_override.min(u32::MAX as u64) as u32);
    }
    attempt_options
}

/// Maps to CC `CLAUDE_ENABLE_STREAM_WATCHDOG` gate around the idle timers.
fn stream_watchdog_enabled() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_ENABLE_STREAM_WATCHDOG").as_deref(),
    )
}

/// Maps to CC `STREAM_IDLE_TIMEOUT_MS` (`claude.ts:1877-1878`):
/// `parseInt(process.env.CLAUDE_STREAM_IDLE_TIMEOUT_MS || '', 10) || 90_000`.
/// A negative value, or one above 2^31-1, would make CC's `setTimeout` fire
/// after 1 ms; those take the default here (deviation, `ENV_REDESIGN` D9).
fn stream_idle_timeout_ms() -> u64 {
    let parsed = crate::utils::string_utils::js_parse_int(
        &crate::utils::process_env::var("CLAUDE_STREAM_IDLE_TIMEOUT_MS").unwrap_or_default(),
        Some(10),
    );
    if (1.0..=f64::from(i32::MAX)).contains(&parsed) {
        parsed as u64
    } else {
        90_000
    }
}

/// Maps to CC `STALL_THRESHOLD_MS` (30s gap between stream events).
const STREAM_STALL_THRESHOLD_MS: u64 = 30_000;

fn stream_event_type_label(
    event: &anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent,
) -> &'static str {
    use anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent as Event;
    match event {
        Event::MessageStart { .. } => "message_start",
        Event::MessageDelta { .. } => "message_delta",
        Event::MessageStop { .. } => "message_stop",
        Event::ContentBlockStart { .. } => "content_block_start",
        Event::ContentBlockDelta { .. } => "content_block_delta",
        Event::ContentBlockStop { .. } => "content_block_stop",
        Event::Ping => "ping",
    }
}

/// Maps to CC `services/api/claude.ts:2171-2208` `content_block_stop`.
///
/// Tests that need a streamed row build it here, so the fixture carries the
/// `MessageIdentity` envelope every real one does.
pub(crate) fn assistant_message_for_completed_block(
    assistant_content: crate::types::message::AssistantContent,
    model: Option<String>,
    request_id: Option<String>,
    api_message_id: Option<String>,
    stop_reason: Option<crate::types::message::StopReason>,
    usage: Option<crate::types::message::TokenUsage>,
) -> AssistantMessage {
    let identity = crate::types::message::AssistantMessageIdentity::new(request_id, api_message_id);
    AssistantMessage {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now(),
        content: vec![
            assistant_content,
            crate::types::message::AssistantContent::MessageIdentity(identity),
        ],
        model,
        stop_reason,
        usage,
    }
}

/// `Ok(false)` when the consumer stopped pulling: CC's generator is never
/// resumed past that yield. `locals` carries what the stream moved either way,
/// a failed stream's partial cost included.
async fn drain_sdk_message_stream_to_channel(
    mut stream: SdkMessageStream,
    tools: &[Tool],
    options: &Options,
    resolved_model: &str,
    attempt_start: std::time::Instant,
    stream_request_id: Option<&str>,
    max_output_tokens: i64,
    locals: &mut StreamLocals,
    tx: tokio::sync::mpsc::Sender<QueryModelStreamItem>,
) -> anyhow::Result<bool> {
    let mut blocks: HashMap<usize, ActiveClaudeStreamBlock> = HashMap::new();
    let mut content_block_count = 0usize;
    let mut new_messages_len = 0usize;
    let mut has_tool_use = false;
    let mut response_model = Some(options.model.clone());
    let mut response_api_message_id = None;
    let mut stop_reason = None;
    let mut usage = None;
    let mut deferred_api_error: Option<SystemApiErrorMessage> = None;
    let stream_started_at = std::time::Instant::now();
    let mut saw_first_stream_event = false;
    let mut stream_event_count: u64 = 0;
    let mut stream_event_types: Vec<&'static str> = Vec::new();
    let mut first_ttft_ms: Option<u64> = None;

    // Maps to CC streaming idle timeout watchdog + stall detection
    // (`services/api/claude.ts` around STREAM_IDLE_TIMEOUT_MS / STALL_THRESHOLD_MS).
    let watchdog_enabled = stream_watchdog_enabled();
    let idle_timeout = std::time::Duration::from_millis(stream_idle_timeout_ms());
    let idle_warning = idle_timeout / 2;
    let mut last_event_at: Option<std::time::Instant> = None;
    let mut stall_count: u64 = 0;
    let mut total_stall_time = std::time::Duration::ZERO;
    let mut idle_period_started = std::time::Instant::now();
    let mut idle_warning_emitted = false;
    // Maps to CC `signal` on `beta.messages.create(..., { signal })`: Esc must
    // stop mid-SSE drain after the HTTP handshake (request-level abort alone
    // is insufficient once the body stream is open).
    let abort_signal = options.abort_signal.clone();

    use anthropic_sdk::resources::beta::messages::{
        BetaMessageStreamEvent as Event, BetaStopReason,
    };
    use futures::StreamExt;
    loop {
        // Maps to CC `signal.aborted` checks around the stream consumer.
        if abort_signal
            .as_ref()
            .is_some_and(anthropic_sdk::AbortSignal::is_aborted)
        {
            drop(stream);
            return Err(anyhow::Error::new(anthropic_sdk::ApiError::UserAbort {
                message: "Request was aborted.".to_owned(),
            }));
        }

        let next_event = stream.next();
        tokio::pin!(next_event);
        let abort_wait = async {
            match abort_signal.clone() {
                Some(mut signal) => signal.aborted().await,
                None => futures::future::pending().await,
            }
        };
        tokio::pin!(abort_wait);

        let event = if watchdog_enabled {
            let until_warning = idle_warning.saturating_sub(idle_period_started.elapsed());
            let until_timeout = idle_timeout.saturating_sub(idle_period_started.elapsed());
            tokio::select! {
                biased;
                event = &mut next_event => event,
                _ = &mut abort_wait => {
                    drop(next_event);
                    drop(stream);
                    return Err(anyhow::Error::new(anthropic_sdk::ApiError::UserAbort {
                        message: "Request was aborted.".to_owned(),
                    }));
                }
                _ = tokio::time::sleep(until_warning), if !idle_warning_emitted => {
                    let warn_ms = idle_warning.as_millis();
                    crate::utils::debug::log_for_debugging_with_level(
                        &format!(
                            "Streaming idle warning: no chunks received for {}s",
                            warn_ms as f64 / 1000.0
                        ),
                        crate::utils::debug::DebugLogLevel::Warn,
                    );
                    idle_warning_emitted = true;
                    continue;
                }
                _ = tokio::time::sleep(until_timeout) => {
                    crate::utils::debug::log_for_debugging_with_level(
                        &format!(
                            "Streaming idle timeout: no chunks received for {}s, aborting stream",
                            idle_timeout.as_secs()
                        ),
                        crate::utils::debug::DebugLogLevel::Error,
                    );
                    // Drop the stream to abort the underlying SSE body (CC
                    // `releaseStreamResources()` / abort controller).
                    drop(next_event);
                    drop(stream);
                    super::api_trace::emit_current(
                        "request_failed",
                        serde_json::json!({
                            "reason": "stream_idle_timeout",
                            "event_count": stream_event_count,
                        }),
                    );
                    anyhow::bail!("Stream idle timeout - no chunks received");
                }
            }
        } else {
            tokio::select! {
                biased;
                event = &mut next_event => event,
                _ = &mut abort_wait => {
                    drop(next_event);
                    drop(stream);
                    return Err(anyhow::Error::new(anthropic_sdk::ApiError::UserAbort {
                        message: "Request was aborted.".to_owned(),
                    }));
                }
            }
        };

        let Some(event) = event else {
            break;
        };
        // The event stays the beta `part` CC's loop reads (`claude.ts:1979`):
        // narrowing it to the non-beta type failed on every beta-only value,
        // a stop reason such as `model_context_window_exceeded` included.
        // `beta_event` is its JSON, for the usage fields (`speed`,
        // `iterations`) pricing reads and for the yielded stream event.
        let (event, beta_event) = match event {
            Ok(event) => {
                let beta_event = serde_json::to_value(&event)?;
                (event, beta_event)
            }
            Err(error) => {
                super::api_trace::emit_current(
                    "request_failed",
                    serde_json::json!({
                        "reason": "stream_error",
                        "error": error.to_string(),
                        "event_count": stream_event_count,
                    }),
                );
                return Err(error.into());
            }
        };
        stream_event_count += 1;
        let event_label = stream_event_type_label(&event);
        if stream_event_types.len() < 64 {
            stream_event_types.push(event_label);
        }

        // Reset idle timers on every chunk (CC `resetStreamIdleTimer()`).
        idle_period_started = std::time::Instant::now();
        idle_warning_emitted = false;

        let now = std::time::Instant::now();
        // Stall detection: only after first event so TTFB is not counted.
        if let Some(last) = last_event_at {
            let gap = now.saturating_duration_since(last);
            if gap.as_millis() as u64 > STREAM_STALL_THRESHOLD_MS {
                stall_count += 1;
                total_stall_time += gap;
                crate::utils::debug::log_for_debugging_with_level(
                    &format!(
                        "Streaming stall detected: {:.1}s gap between events (stall #{stall_count}, event={})",
                        gap.as_secs_f64(),
                        event_label
                    ),
                    crate::utils::debug::DebugLogLevel::Warn,
                );
            }
        }
        last_event_at = Some(now);

        if !saw_first_stream_event {
            saw_first_stream_event = true;
            // Maps to: CC `Stream started - received first chunk`
            crate::utils::debug::log_for_debugging("Stream started - received first chunk");
        }
        // CC `claude.ts:1982`, `:2302`: `ttftMs = Date.now() - start` from the
        // attempt's start at `message_start`, the one event that carries it.
        let ttft_ms = match &event {
            Event::MessageStart { .. } => {
                let ms = attempt_start.elapsed().as_millis() as u64;
                locals.ttft_ms = ms;
                first_ttft_ms = Some(ms);
                Some(ms)
            }
            _ => None,
        };
        // CC `claude.ts:1983`, `:2213-2256`: the attempt's usage takes each
        // `message_start` and `message_delta`, and a `message_delta` is priced
        // and added to the session before the event is yielded.
        match &event {
            Event::MessageStart { message, .. } => {
                locals.partial_message_model = Some(message.model.clone());
                locals.usage = update_usage(
                    &locals.usage,
                    beta_event
                        .pointer("/message/usage")
                        .and_then(JsonValue::as_object),
                );
            }
            Event::MessageDelta { .. } => {
                locals.usage = update_usage(
                    &locals.usage,
                    beta_event.get("usage").and_then(JsonValue::as_object),
                );
                locals.stop_reason = beta_event
                    .pointer("/delta/stop_reason")
                    .and_then(JsonValue::as_str)
                    .map(str::to_string);
                let cost_for_part =
                    crate::utils::model_cost::calculate_usd_cost(resolved_model, &locals.usage);
                locals.cost_usd += crate::cost_tracker::add_to_total_session_cost(
                    cost_for_part,
                    &locals.usage,
                    &options.model,
                );
            }
            _ => {}
        }
        // The part is handled first — a stopped block's assistant goes out
        // here — and yielded after (`claude.ts:2299-2303`), so the assistant
        // precedes its `content_block_stop` event.
        'handled: {
            match event {
                Event::MessageStart { message, .. } => {
                    let message = *message;
                    response_api_message_id = Some(message.id.clone());
                    response_model = Some(message.model);
                    usage = Some(sdk_usage_to_token_usage(&message.usage));
                }
                Event::MessageDelta {
                    delta,
                    usage: delta_usage,
                    ..
                } => {
                    let raw_stop_reason = delta.stop_reason.clone().into_option();
                    // CC `claude.ts:2242`: `stopReason = part.delta.stop_reason`,
                    // a null included.
                    stop_reason =
                        sdk_stop_reason_to_message_stop_reason(delta.stop_reason.into_option());
                    match raw_stop_reason {
                        Some(BetaStopReason::MaxTokens) => {
                            crate::services::analytics::log_event(
                                "tengu_max_tokens_reached",
                                serde_json::json!({"max_tokens": max_output_tokens}),
                            );
                            deferred_api_error = Some(max_output_tokens_system_api_error_message(
                                max_output_tokens,
                            ));
                        }
                        // CC `claude.ts:2279-2292`: the same recovery as
                        // `max_tokens` — the response was cut off.
                        Some(BetaStopReason::ModelContextWindowExceeded) => {
                            crate::services::analytics::log_event(
                                "tengu_context_window_exceeded",
                                serde_json::json!({
                                    "max_tokens": max_output_tokens,
                                    "output_tokens": locals.usage.output_tokens,
                                }),
                            );
                            deferred_api_error =
                                Some(context_window_exceeded_system_api_error_message());
                        }
                        _ => {}
                    }
                    usage = Some(merge_sdk_delta_usage(usage, &delta_usage));
                    if tx
                        .send(QueryModelStreamItem::AssistantDelta {
                            stop_reason: stop_reason.clone(),
                            usage: usage.clone(),
                        })
                        .await
                        .is_err()
                    {
                        return Ok(false);
                    }
                }
                Event::ContentBlockStart {
                    content_block,
                    index,
                    ..
                } => {
                    blocks.insert(index, ActiveClaudeStreamBlock::started(content_block));
                }
                Event::ContentBlockDelta { delta, index, .. } => {
                    let delta_item = stream_item_for_delta(&delta);
                    if let Some(block) = blocks.get_mut(&index) {
                        block.push_delta(delta)?;
                    }
                    if let Some(item) = delta_item {
                        if tx.send(QueryModelStreamItem::Content(item)).await.is_err() {
                            return Ok(false);
                        }
                    }
                }
                Event::ContentBlockStop { index, .. } => {
                    if let Some(mut block) = blocks.remove(&index) {
                        // CC pushes one of `newMessages` per stopped block.
                        new_messages_len += 1;
                        block.normalize_api_content(
                            tools,
                            options.agent_id.as_ref().map(|id| id.0.as_str()),
                        )?;
                        if let Some(item) = block.into_item() {
                            has_tool_use |= matches!(
                                item,
                                ClaudeStreamItem::ToolUse {
                                    is_server: false,
                                    ..
                                }
                            );
                            let Some(assistant_content) =
                                claude_stream_item_to_assistant_content(item)
                            else {
                                break 'handled;
                            };
                            content_block_count += 1;
                            // CC `:2201` `requestId: streamRequestId ??
                            // undefined`: the response header's id. The
                            // `message_start` message's `_request_id` is
                            // not on the wire, so never filled on a stream.
                            let assistant = assistant_message_for_completed_block(
                                assistant_content,
                                response_model.clone(),
                                stream_request_id.map(str::to_string),
                                response_api_message_id.clone(),
                                stop_reason.clone(),
                                usage.clone(),
                            );
                            // Maps to CC `services/api/claude.ts:2171-2208`: every
                            // completed API content block is a distinct typed
                            // AssistantMessage with its own transcript UUID,
                            // pushed onto `newMessages` before it is yielded.
                            if locals.first_message_model.is_none() {
                                locals.first_message_model = assistant.model.clone();
                            }
                            if tx
                                .send(QueryModelStreamItem::Assistant(assistant))
                                .await
                                .is_err()
                            {
                                return Ok(false);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // CC yields the part itself (`claude.ts:2299-2303`), with nothing
        // added to it; the response header's request id goes on each
        // assistant (`:2201`).
        if tx
            .send(QueryModelStreamItem::Stream(StreamEvent::ApiEvent {
                event: beta_event,
                ttft_ms,
            }))
            .await
            .is_err()
        {
            return Ok(false);
        }
    }

    // CC `claude.ts:2350-2363`: a stream that never sent `message_start`, or
    // completed no content block and no stop reason, did not finish; it is
    // thrown into the streaming catch, which falls back to non-streaming. A
    // legitimate empty response (structured output's second turn) has a
    // stop reason.
    if locals.partial_message_model.is_none()
        || (new_messages_len == 0 && locals.stop_reason.is_none())
    {
        crate::utils::debug::log_for_debugging_with_level(
            if locals.partial_message_model.is_none() {
                "Stream completed without receiving message_start event - triggering non-streaming fallback"
            } else {
                "Stream completed with message_start but no content blocks completed - triggering non-streaming fallback"
            },
            crate::utils::debug::DebugLogLevel::Error,
        );
        crate::services::analytics::log_event(
            "tengu_stream_no_events",
            serde_json::json!({
                "model": options.model,
                "request_id": stream_request_id.unwrap_or("unknown"),
            }),
        );
        return Err(anyhow::anyhow!("Stream ended without receiving any events"));
    }

    // Maps to CC stall summary after a clean stream exit.
    if stall_count > 0 {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "Streaming completed with {stall_count} stall(s), total stall time: {:.1}s",
                total_stall_time.as_secs_f64()
            ),
            crate::utils::debug::DebugLogLevel::Warn,
        );
    }

    let assistant_stop_reason = stop_reason;
    let assistant_model = response_model.or_else(|| Some(options.model.clone()));
    let duration_ms = stream_started_at.elapsed().as_millis() as u64;
    super::api_trace::emit_current(
        "stream_meta",
        serde_json::json!({
            "event_count": stream_event_count,
            "event_types": stream_event_types,
            "ttft_ms": first_ttft_ms,
            "duration_ms": duration_ms,
            "stall_count": stall_count,
            "stop_reason": assistant_stop_reason.as_ref().map(|r| format!("{r:?}")),
            "content_blocks": content_block_count,
            "has_tool_use": has_tool_use,
        }),
    );
    super::dump_prompts::dump_response_value(
        &serde_json::json!({
            "stream": true,
            "chunks": stream_event_types.iter().map(|t| serde_json::json!({ "type": t })).collect::<Vec<_>>(),
            "ttft_ms": first_ttft_ms,
            "duration_ms": duration_ms,
            "stop_reason": assistant_stop_reason.as_ref().map(|r| format!("{r:?}")),
        }),
        // CC's `createDumpPromptsFetch` closure (`dumpPrompts.ts:146-190`) owns
        // request AND response with the ONE `agentIdOrSessionId` it was built
        // with, so both halves land in the same per-agent file.
        options.agent_id.as_ref().map(|id| id.0.as_str()),
    );
    super::api_trace::emit_current(
        "request_done",
        serde_json::json!({
            "duration_ms": duration_ms,
            "event_count": stream_event_count,
            "model": assistant_model,
        }),
    );
    if assistant_stop_reason == Some(crate::types::message::StopReason::Refusal) {
        // CC `claude.ts:2258-2261` passes `options.model`, not the model the
        // response reports.
        if let Some(error) = refusal_system_api_error_message(&options.model) {
            if tx
                .send(QueryModelStreamItem::SystemError(error))
                .await
                .is_err()
            {
                return Ok(false);
            }
        }
    }
    if let Some(error) = deferred_api_error {
        if tx
            .send(QueryModelStreamItem::SystemError(error))
            .await
            .is_err()
        {
            return Ok(false);
        }
    }

    Ok(true)
}

/// CC `queryModel`'s `let`s that `withRetry`'s callback moves
/// (`claude.ts:1506-1511`, `:1773`): `start`, `attemptNumber` and
/// `isFastModeRequest` on every attempt (`:1786-1789`), `clientRequestId`
/// on the attempt that sends, `streamRequestId` and `streamResponse` (its
/// headers here) on the one that opens the stream (`:1813-1835`). The
/// non-streaming fallback moves `attemptNumber` alone (`:2563-2566`,
/// `:2660-2663`). Shared with the retry operation, hence the lock.
#[derive(Debug, Clone)]
struct AttemptLocals {
    start: std::time::Instant,
    attempt_number: u32,
    is_fast_mode_request: bool,
    client_request_id: Option<String>,
    stream_request_id: Option<String>,
    stream_response_headers: Option<HashMap<String, String>>,
}

/// CC `queryModel`'s `let`s the stream loop moves for
/// `logAPISuccessAndDuration` (`claude.ts:1761-1767`): `partialMessage`'s
/// model, the first of `newMessages`' models, `ttftMs`, `usage`, `costUSD`
/// and `stopReason`. A non-streaming fallback's message overwrites `usage`
/// and `stopReason` and adds to `costUSD` (`:2817-2830`).
#[derive(Debug, Clone)]
struct StreamLocals {
    partial_message_model: Option<String>,
    first_message_model: Option<String>,
    ttft_ms: u64,
    usage: NonNullableUsage,
    cost_usd: f64,
    stop_reason: Option<String>,
}

impl StreamLocals {
    fn new() -> Self {
        Self {
            partial_message_model: None,
            first_message_model: None,
            ttft_ms: 0,
            usage: super::logging::EMPTY_USAGE,
            cost_usd: 0.0,
            stop_reason: None,
        }
    }
}

/// Maps to: CC `claude.ts:2270-2276` — `apiError` and `error` both
/// `'max_output_tokens'`, no `errorDetails`.
fn max_output_tokens_system_api_error_message(max_output_tokens: i64) -> SystemApiErrorMessage {
    let content = format!(
        "{}: Claude's response exceeded the {} output token maximum. To configure this behavior, set the CLAUDE_CODE_MAX_OUTPUT_TOKENS environment variable.",
        crate::services::api::errors::API_ERROR_MESSAGE_PREFIX,
        max_output_tokens,
    );
    SystemApiErrorMessage {
        content,
        api_error: "max_output_tokens".to_string(),
        error: "max_output_tokens".to_string(),
        error_details: None,
    }
}

/// Maps to: CC `claude.ts:2279-2292` — the `max_output_tokens` error of a
/// response the model's context window cut off.
fn context_window_exceeded_system_api_error_message() -> SystemApiErrorMessage {
    SystemApiErrorMessage {
        content: format!(
            "{}: The model has reached its context window limit.",
            crate::services::api::errors::API_ERROR_MESSAGE_PREFIX,
        ),
        api_error: "max_output_tokens".to_string(),
        error: "max_output_tokens".to_string(),
        error_details: None,
    }
}

fn refusal_system_api_error_message(model: &str) -> Option<SystemApiErrorMessage> {
    let api_message = crate::services::api::errors::get_error_message_if_refusal(
        Some(crate::services::api::errors::ApiStopReason::Refusal),
        model,
    )?;
    let content = api_message
        .content
        .iter()
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Some(SystemApiErrorMessage {
        content,
        api_error: String::new(),
        error: api_message
            .error
            .map(|error| error.as_str().to_string())
            .unwrap_or_default(),
        error_details: api_message.error_details,
    })
}

fn sdk_stop_reason_to_message_stop_reason(
    stop_reason: Option<anthropic_sdk::resources::beta::messages::BetaStopReason>,
) -> Option<crate::types::message::StopReason> {
    use crate::types::message::StopReason;
    use anthropic_sdk::resources::beta::messages::BetaStopReason;
    stop_reason.map(|reason| match reason {
        BetaStopReason::EndTurn => StopReason::EndTurn,
        BetaStopReason::ToolUse => StopReason::ToolUse,
        BetaStopReason::MaxTokens => StopReason::MaxTokens,
        BetaStopReason::StopSequence => StopReason::StopSequence,
        BetaStopReason::PauseTurn => StopReason::PauseTurn,
        BetaStopReason::Compaction => StopReason::Compaction,
        BetaStopReason::Refusal => StopReason::Refusal,
        BetaStopReason::ModelContextWindowExceeded => StopReason::ModelContextWindowExceeded,
        BetaStopReason::Other(reason) => StopReason::Other(reason),
    })
}

fn sdk_usage_to_token_usage(
    usage: &anthropic_sdk::resources::beta::messages::BetaUsage,
) -> crate::types::message::TokenUsage {
    crate::types::message::TokenUsage {
        input_tokens: nonnegative_i64_to_u64(usage.input_tokens),
        output_tokens: nonnegative_i64_to_u64(usage.output_tokens),
        cache_creation_input_tokens: usage
            .cache_creation_input_tokens
            .into_option()
            .map(nonnegative_i64_to_u64)
            .unwrap_or(0),
        cache_read_input_tokens: usage
            .cache_read_input_tokens
            .into_option()
            .map(nonnegative_i64_to_u64)
            .unwrap_or(0),
        // CC reads this undocumented cache-editing field via an `unknown`
        // cast because it is absent from the v0.74 SDK Usage interface.
        cache_deleted_input_tokens: sdk_cache_deleted_input_tokens(usage).unwrap_or(0),
    }
}

/// The assistant's usage after a `message_delta`: CC writes `updateUsage`'s
/// result to the last message (`claude.ts:2214`, `:2244-2248`), which takes
/// an input or cache count only when it is `!== null && > 0`
/// (`:2932-2945`), so a delta's `0` does not overwrite `message_start`'s.
fn merge_sdk_delta_usage(
    current: Option<crate::types::message::TokenUsage>,
    delta: &anthropic_sdk::resources::beta::messages::BetaMessageDeltaUsage,
) -> crate::types::message::TokenUsage {
    let current = current.unwrap_or_default();
    crate::types::message::TokenUsage {
        input_tokens: delta
            .input_tokens
            .into_option()
            .filter(|tokens| *tokens > 0)
            .map(nonnegative_i64_to_u64)
            .unwrap_or(current.input_tokens),
        output_tokens: nonnegative_i64_to_u64(delta.output_tokens),
        cache_creation_input_tokens: delta
            .cache_creation_input_tokens
            .into_option()
            .filter(|tokens| *tokens > 0)
            .map(nonnegative_i64_to_u64)
            .unwrap_or(current.cache_creation_input_tokens),
        cache_read_input_tokens: delta
            .cache_read_input_tokens
            .into_option()
            .filter(|tokens| *tokens > 0)
            .map(nonnegative_i64_to_u64)
            .unwrap_or(current.cache_read_input_tokens),
        cache_deleted_input_tokens: sdk_cache_deleted_input_tokens(delta)
            .filter(|tokens| *tokens > 0)
            .unwrap_or(current.cache_deleted_input_tokens),
    }
}

/// Maps to: CC `services/api/claude.ts:2965-2980` dynamic access to the
/// undocumented `cache_deleted_input_tokens` usage extension.
///
/// Keeping the lookup at the serialized boundary avoids adding a non-v0.74
/// field back to the SDK's public `Usage` structs. The SDK's usage types keep
/// the keys they do not declare, so a typed value carries it as CC's
/// `unknown` cast finds it, and so does raw JSON. CC reads the
/// field only under `feature('CACHED_MICROCOMPACT')` (`:2970`, `:3024`), off
/// in the production build.
fn sdk_cache_deleted_input_tokens<T: Serialize>(usage: &T) -> Option<u64> {
    if !crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CachedMicrocompact,
    ) {
        return None;
    }
    serde_json::to_value(usage)
        .ok()?
        .get("cache_deleted_input_tokens")?
        .as_i64()
        .map(nonnegative_i64_to_u64)
}

fn nonnegative_i64_to_u64(value: i64) -> u64 {
    value.max(0) as u64
}

/// Items yielded by the queryModelWithStreaming channel.
/// The public event boundaries map to CC's
/// `StreamEvent | AssistantMessage | SystemAPIErrorMessage` generator, while
/// `Content`/legacy `CompletedContent` project previews, while
/// `AssistantDelta` models CC's post-yield reference mutation of the last
/// per-block assistant without mutating transcript history on every token.
#[derive(Debug, Clone)]
pub enum QueryModelStreamItem {
    Stream(StreamEvent),
    /// Streaming content-block delta/progress item. Text/thinking variants are
    /// previews only; the completed formal block is sent as `CompletedContent`.
    Content(ClaudeStreamItem),
    /// Legacy compatibility seam for injected deps that still separate a
    /// completed block from its assistant envelope. Production streaming emits
    /// `Assistant` directly at every `content_block_stop`.
    CompletedContent(ClaudeStreamItem),
    /// Rust transport for CC's post-yield reference mutation in
    /// `message_delta`: the final usage/stop reason is written back to the last
    /// assistant envelope yielded at `content_block_stop`.
    AssistantDelta {
        stop_reason: Option<crate::types::message::StopReason>,
        usage: Option<crate::types::message::TokenUsage>,
    },
    /// Maps to CC `options.onStreamingFallback()`: query.ts tombstones
    /// orphaned partial stream rows before accepting the non-streaming
    /// fallback assistant. Rust uses this typed signal to reset partial
    /// assistant buffers at the same generator boundary.
    StreamingFallback,
    /// Maps to CC `FallbackTriggeredError` thrown from `withRetry` while the
    /// stream opens or inside `executeNonStreamingRequest(...)`, and rethrown
    /// to `query.ts` (`claude.ts:2603-2605`, `:2692-2694`) so the query loop,
    /// not the API adapter, owns the model switch retry.
    ModelFallback {
        original_model: String,
        fallback_model: String,
    },
    Assistant(AssistantMessage),
    /// The `SystemAPIErrorMessage` component of CC's generator union
    /// (`claude.ts:1025`): the retry heartbeat `withRetry` yields
    /// (`withRetry.ts:493,509`), re-yielded whole by `queryModel`
    /// (`claude.ts:1848-1856`) and passed through `query.ts` untouched
    /// (`query.ts:659,824`) into REPL messages (`REPL.tsx:3496`).
    /// Non-terminal: the request is still retrying. Always the
    /// `SystemMessage::ApiError` member.
    ///
    /// Distinct from [`Self::SystemError`], the Rust-side terminal error row
    /// (CC yields assistant API-error messages for those paths — recorded
    /// seam).
    SystemApiError(crate::types::message::SystemMessage),
    SystemError(SystemApiErrorMessage),
}

async fn execute_non_streaming_fallback_to_assistant(
    messages: &[Message],
    system_prompt: &SystemPrompt,
    thinking_config: &ThinkingConfig,
    tools: &[Tool],
    options: &Options,
    beta_capture: &SdkRequestBetaCapture,
    fast_mode: Option<bool>,
    initial_consecutive_529_errors: Option<u32>,
    query_source: Option<&str>,
    stream_request_id: Option<String>,
    on_attempt: impl Fn(u32) + Send + Sync,
    tx: tokio::sync::mpsc::Sender<QueryModelStreamItem>,
) -> anyhow::Result<NonStreamingFallbackMessage> {
    // Maps to CC `queryModel(...)` streaming-error fallback: reuse the same
    // paramsFromContext shape as the streaming attempt, run
    // `executeNonStreamingRequest(...)`, then normalize the returned message
    // into the typed assistant item yielded by the query generator.
    let result = execute_non_streaming_request_with_initial_consecutive_529_errors(
        &options.model,
        &options.query_source,
        options.fallback_model.as_deref(),
        thinking_config,
        fast_mode,
        || {
            let plan = build_sdk_message_create_plan(
                messages,
                system_prompt,
                thinking_config,
                tools,
                options,
            )?;
            sdk_message_body_with_private_overrides(&plan.params, &plan.private_body_overrides)
        },
        on_attempt,
        None,
        initial_consecutive_529_errors,
        query_source,
        || {
            build_sdk_message_request_options(
                messages,
                thinking_config,
                options,
                beta_capture,
                None,
                anthropic_sdk::RequestOptions::default(),
            )
        },
        options
            .abort_signal
            .as_ref()
            .map(anthropic_sdk::AbortSignal::watch_receiver),
        Some(tx),
    )
    .await?;
    let usage = update_usage(
        &super::logging::EMPTY_USAGE,
        result.get("usage").and_then(JsonValue::as_object),
    );
    let stop_reason = result
        .get("stop_reason")
        .and_then(JsonValue::as_str)
        .map(str::to_string);
    let assistant = sdk_message_response_to_assistant_message(
        result,
        tools,
        options.agent_id.as_ref().map(|id| id.0.as_str()),
        stream_request_id,
    )?;
    Ok(NonStreamingFallbackMessage {
        assistant,
        usage,
        stop_reason,
    })
}

/// CC's fallback `m` (`claude.ts:2571-2594`, `:2668-2687`) with the two
/// fields of `m.message` the `finally` reads that the typed message does not
/// keep raw: its usage, through `updateUsage(EMPTY_USAGE, …)`, and its
/// `stop_reason`.
struct NonStreamingFallbackMessage {
    assistant: AssistantMessage,
    usage: NonNullableUsage,
    stop_reason: Option<String>,
}

/// CC `yield m` for a non-streaming fallback message, then the `finally`'s
/// fallback cost (`claude.ts:2817-2830`): the message is priced and added to
/// the session whether or not the consumer took it, since the `finally` also
/// runs on `.return()` at that yield. `false` when the consumer stopped.
async fn yield_non_streaming_fallback_message(
    tx: &tokio::sync::mpsc::Sender<QueryModelStreamItem>,
    fallback: NonStreamingFallbackMessage,
    resolved_model: &str,
    options: &Options,
    locals: &mut StreamLocals,
) -> bool {
    // `newMessages.push(m)` before the yield.
    if locals.first_message_model.is_none() {
        locals.first_message_model = fallback.assistant.model.clone();
    }
    let delivered = tx
        .send(QueryModelStreamItem::Assistant(fallback.assistant))
        .await
        .is_ok();
    locals.usage = fallback.usage;
    locals.stop_reason = fallback.stop_reason;
    let fallback_cost = crate::utils::model_cost::calculate_usd_cost(resolved_model, &locals.usage);
    locals.cost_usd += crate::cost_tracker::add_to_total_session_cost(
        fallback_cost,
        &locals.usage,
        &options.model,
    );
    delivered
}

/// `stream_request_id` is CC's `streamRequestId` (`claude.ts:2580`): the
/// failed stream's response-header id, not the fallback response's own.
fn sdk_message_response_to_assistant_message(
    mut value: serde_json::Value,
    tools: &[Tool],
    agent_id: Option<&str>,
    stream_request_id: Option<String>,
) -> anyhow::Result<AssistantMessage> {
    // CC :2574/:2671 normalizes before the yielded assistant enters persistence.
    if let Some(content) = value.get("content").and_then(serde_json::Value::as_array) {
        value["content"] =
            crate::utils::messages::normalize_content_from_api(content, tools, agent_id)
                .map_err(anyhow::Error::msg)?
                .into();
    }
    let cache_deleted_input_tokens = value.get("usage").and_then(sdk_cache_deleted_input_tokens);
    // The beta message `executeNonStreamingRequest` returns (`claude.ts:841`).
    let message: anthropic_sdk::resources::beta::messages::BetaMessage =
        serde_json::from_value(value).map_err(|error| {
            anyhow::anyhow!("failed to parse non-streaming fallback response: {error}")
        })?;
    let identity = crate::types::message::AssistantMessageIdentity::new(
        stream_request_id,
        Some(message.id.clone()),
    );
    let mut content = message
        .content
        .into_iter()
        .filter_map(|block| {
            ActiveClaudeStreamBlock::from_content_block(block)
                .into_item()
                .and_then(claude_stream_item_to_assistant_content)
        })
        .collect::<Vec<_>>();
    content.push(crate::types::message::AssistantContent::MessageIdentity(
        identity,
    ));
    let mut usage = sdk_usage_to_token_usage(&message.usage);
    if let Some(cache_deleted_input_tokens) = cache_deleted_input_tokens {
        usage.cache_deleted_input_tokens = cache_deleted_input_tokens;
    }
    Ok(AssistantMessage {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now(),
        content,
        model: Some(message.model),
        stop_reason: sdk_stop_reason_to_message_stop_reason(message.stop_reason.into_option()),
        usage: Some(usage),
    })
}

/// CC `errorFromRetry instanceof FallbackTriggeredError`.
fn is_fallback_triggered(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::services::api::with_retry::FallbackTriggeredError>()
        .is_some()
}

fn model_fallback_stream_item_from_error(error: &anyhow::Error) -> Option<QueryModelStreamItem> {
    let fallback =
        error.downcast_ref::<crate::services::api::with_retry::FallbackTriggeredError>()?;
    Some(QueryModelStreamItem::ModelFallback {
        original_model: fallback.original_model.clone(),
        fallback_model: fallback.fallback_model.clone(),
    })
}

/// Maps to: CC `claude.ts:2756-2760` + `:2801-2804` — unwrap a
/// `CannotRetryError` to its `originalError` and `retryContext.model`, then
/// `getAssistantMessageFromError(error, errorModel)`.
///
/// The raw error text goes through [`sdk_error_message_without_secrets`]
/// before the message is built, so CC's own copy (`Your ANTHROPIC_API_KEY
/// belongs to …`, the internal tool_use text's blank line) comes through
/// intact.
fn system_api_error_message_from_error(
    error: &anyhow::Error,
    model: &str,
) -> SystemApiErrorMessage {
    let (error_info, error_model) =
        match error.downcast_ref::<crate::services::api::with_retry::CannotRetryError>() {
            Some(cannot_retry) => (
                cannot_retry.original_error.api_error_info(),
                cannot_retry.retry_context.model.as_str(),
            ),
            None => (
                crate::services::api::errors::ApiErrorInfo::from_error(error),
                model,
            ),
        };
    let message = crate::services::api::errors::get_assistant_message_from_error(
        &api_error_info_without_secrets(error_info),
        error_model,
    );
    SystemApiErrorMessage {
        content: message
            .content
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        api_error: String::new(),
        error: message
            .error
            .map(|error| error.as_str().to_string())
            .unwrap_or_default(),
        error_details: message.error_details,
    }
}

fn api_error_info_without_secrets(
    error: crate::services::api::errors::ApiErrorInfo,
) -> crate::services::api::errors::ApiErrorInfo {
    use crate::services::api::errors::ApiErrorInfo;
    match error {
        ApiErrorInfo::Http {
            status,
            message,
            headers,
            body,
        } => ApiErrorInfo::Http {
            status,
            message: sdk_error_message_without_secrets(message),
            headers,
            body,
        },
        ApiErrorInfo::Connection { message, details } => ApiErrorInfo::Connection {
            message: sdk_error_message_without_secrets(message),
            details,
        },
        ApiErrorInfo::ConnectionTimeout { message } => ApiErrorInfo::ConnectionTimeout {
            message: sdk_error_message_without_secrets(message),
        },
        ApiErrorInfo::Aborted { message } => ApiErrorInfo::Aborted {
            message: sdk_error_message_without_secrets(message),
        },
        ApiErrorInfo::Sdk(message) => ApiErrorInfo::Sdk(sdk_error_message_without_secrets(message)),
        ApiErrorInfo::Image(message) => {
            ApiErrorInfo::Image(sdk_error_message_without_secrets(message))
        }
        ApiErrorInfo::Other(message) => {
            ApiErrorInfo::Other(sdk_error_message_without_secrets(message))
        }
    }
}

fn is_non_streaming_fallback_disabled() -> bool {
    // Maps to CC `CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK`. GrowthBook gates
    // are not available in Cometix's direct API adapter, so only the explicit
    // env kill switch is honored here.
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK").as_deref(),
    )
}

fn should_fallback_stream_creation_error_to_non_streaming(error: &anyhow::Error) -> bool {
    // Maps to CC stream-creation catch: only a 404 from the streaming endpoint
    // falls back to non-streaming; model-fallback signals must continue to
    // propagate to query_loop for the official model switch retry.
    let Some(cannot_retry) =
        error.downcast_ref::<crate::services::api::with_retry::CannotRetryError>()
    else {
        return false;
    };
    matches!(
        &cannot_retry.original_error,
        crate::services::api::with_retry::RetryableError::Api(api) if api.status == Some(404)
    )
}

fn stream_error_is_529(error: &anyhow::Error) -> bool {
    if let Some(api_error) = error.downcast_ref::<anthropic_sdk::ApiError>() {
        return api_error.status() == Some(529);
    }
    if let Some(cannot_retry) =
        error.downcast_ref::<crate::services::api::with_retry::CannotRetryError>()
    {
        return matches!(
            &cannot_retry.original_error,
            crate::services::api::with_retry::RetryableError::Api(api) if api.status == Some(529)
        );
    }
    false
}

// ---------------------------------------------------------------------------
// executeNonStreamingRequest
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:818-917
///
/// Helper for non-streaming API requests with retry logic.
/// Encapsulates the common pattern of creating a withRetry generator,
/// iterating to yield system messages, and returning the final message.
///
/// In CC this is an async generator. This entry has no item channel, so its
/// retry messages are drained; the query's streaming fallback passes its own
/// channel to the shared body instead.
///
pub async fn execute_non_streaming_request(
    model: &str,
    source: &str,
    fallback_model: Option<&str>,
    thinking_config: &ThinkingConfig,
    params_builder: impl Fn() -> anyhow::Result<serde_json::Value> + Send + Sync,
) -> anyhow::Result<serde_json::Value> {
    execute_non_streaming_request_with_initial_consecutive_529_errors(
        model,
        source,
        fallback_model,
        thinking_config,
        None,
        params_builder,
        |_| {},
        None,
        None,
        Some(source),
        || Ok(anthropic_sdk::RequestOptions::default()),
        None,
        None,
    )
    .await
}

async fn execute_non_streaming_request_with_initial_consecutive_529_errors(
    model: &str,
    source: &str,
    fallback_model: Option<&str>,
    thinking_config: &ThinkingConfig,
    // CC `retryOptions.fastMode`: `queryModel`'s fallbacks pass
    // `...(isFastModeEnabled() && { fastMode: isFastMode })`.
    fast_mode: Option<bool>,
    params_builder: impl Fn() -> anyhow::Result<serde_json::Value> + Send + Sync,
    // CC `onAttempt(attempt, start, maxOutputTokens)` (`claude.ts:855`), after
    // the attempt's params are built; the port reads the attempt alone.
    on_attempt: impl Fn(u32) + Send + Sync,
    max_output_tokens_override: Option<u32>,
    initial_consecutive_529_errors: Option<u32>,
    // CC `retryOptions.querySource`, apart from the client's `source`: the
    // 404 stream-creation fallback leaves it unset (`claude.ts:2650-2660`).
    query_source: Option<&str>,
    request_options_builder: impl Fn() -> anyhow::Result<anthropic_sdk::RequestOptions> + Send + Sync,
    abort_rx: Option<tokio::sync::watch::Receiver<bool>>,
    system_message_tx: Option<tokio::sync::mpsc::Sender<QueryModelStreamItem>>,
) -> anyhow::Result<serde_json::Value> {
    // Maps to: CC `executeNonStreamingRequest(...)`: create a `withRetry(...)`
    // generator, adjust params for the non-streaming fallback request on each
    // attempt, disable SDK auto-retry (`maxRetries: 0`), and return the final
    // message body. The retry/fallback semantics and error types are owned by
    // `services/api/with_retry.rs`, matching the official API boundary without
    // moving SDK adapter logic into query deps.
    let fallback_timeout_ms = get_nonstreaming_fallback_timeout_ms();
    // CC `claude.ts:2551`, `:2650` `yield* executeNonStreamingRequest(...)`:
    // the fallback's retry messages reach the query like the streaming
    // path's (`open_sdk_message_stream_with_retry`). A caller with no item
    // channel still drains them, so the retry loop never waits on a full
    // channel; the forwarder is joined below so they land before the result.
    let (heartbeat_tx, mut heartbeat_rx) = tokio::sync::mpsc::channel(8);
    let heartbeat_forward = tokio::spawn(async move {
        while let Some(heartbeat) = heartbeat_rx.recv().await {
            if let Some(tx) = system_message_tx.as_ref() {
                let _ = tx
                    .send(QueryModelStreamItem::SystemApiError(heartbeat))
                    .await;
            }
        }
    });
    let retry_query_source = query_source.map(retry_query_source_from_api_source);
    let original_model = model.to_string();
    let params_builder = std::sync::Arc::new(params_builder);
    let on_attempt = std::sync::Arc::new(on_attempt);
    let request_options_builder = std::sync::Arc::new(request_options_builder);
    let client_slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let get_client_slot = std::sync::Arc::clone(&client_slot);
    let get_client_model = model.to_string();
    let get_client_source = source.to_string();

    let result = crate::services::api::with_retry::with_retry(
        move || {
            let client_slot = std::sync::Arc::clone(&get_client_slot);
            let model = get_client_model.clone();
            let source = get_client_source.clone();
            async move {
                let client =
                    super::client::get_anthropic_client(super::client::GetAnthropicClientOptions {
                        api_key: None,
                        max_retries: 0,
                        model: Some(model),
                        source: Some(source),
                    })
                    .await
                    .map_err(crate::services::api::with_retry::RetryableError::Other)?
                    .build()
                    .map_err(|error| {
                        crate::services::api::with_retry::RetryableError::Other(anyhow::Error::new(
                            error,
                        ))
                    })?;
                *client_slot.lock().map_err(|_| {
                    crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(
                        "non-streaming API client slot lock poisoned"
                    ))
                })? = Some(client);
                Ok(())
            }
        },
        move |attempt, retry_context| {
            let original_model = original_model.clone();
            let params_builder = std::sync::Arc::clone(&params_builder);
            let on_attempt = std::sync::Arc::clone(&on_attempt);
            let request_options_builder = std::sync::Arc::clone(&request_options_builder);
            let client_slot = std::sync::Arc::clone(&client_slot);
            async move {
                let client = client_slot
                    .lock()
                    .map_err(|_| {
                        crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(
                            "non-streaming API client slot lock poisoned"
                        ))
                    })?
                    .clone()
                    .ok_or_else(|| {
                        crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(
                            "non-streaming API client was not initialized"
                        ))
                    })?;
                let mut body = build_non_streaming_request_body(
                    &original_model,
                    || params_builder(),
                    max_output_tokens_override,
                )
                .map_err(crate::services::api::with_retry::RetryableError::Other)?;
                on_attempt(attempt);
                apply_retry_context_to_non_streaming_body(&mut body, &retry_context);
                let mut request_options = request_options_builder()
                    .map_err(crate::services::api::with_retry::RetryableError::Other)?;
                request_options.timeout =
                    Some(std::time::Duration::from_millis(fallback_timeout_ms));
                request_options.max_retries = Some(0);
                // The messages and system go as the streaming request's do,
                // as body patches ahead of the extra body params: the typed
                // params cannot hold every block.
                let overrides = take_sdk_private_body_overrides(&mut body);
                apply_sdk_private_body_overrides(&mut request_options, &overrides);
                let mut params: anthropic_sdk::resources::beta::messages::BetaMessageCreateParams =
                    serde_json::from_value(body).map_err(|error| {
                        crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(
                            "non-streaming BetaMessageCreateParams: {error}"
                        ))
                    })?;
                if let Some(header) = request_options
                    .headers
                    .as_ref()
                    .and_then(|headers| headers.get("anthropic-beta"))
                    .and_then(|value| value.as_deref())
                {
                    let betas: Vec<String> = header
                        .split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !betas.is_empty() {
                        params.betas = Some(betas);
                    }
                }

                let response = client
                    .beta()
                    .messages()
                    .create_with_response_and_options(&params, Some(&request_options))
                    .await
                    .map_err(sdk_api_error_to_retryable)?;
                // CC `executeNonStreamingRequest` leaves the quota state to
                // `queryModel`'s finished stream and outer catch.
                serde_json::to_value(response.data).map_err(|error| {
                    crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(
                        "serialize BetaMessage: {error}"
                    ))
                })
            }
        },
        crate::services::api::with_retry::RetryOptions {
            max_retries: None,
            model: model.to_string(),
            fallback_model: fallback_model.map(str::to_string),
            thinking_config: thinking_config.clone(),
            fast_mode,
            abort_rx,
            query_source: retry_query_source,
            initial_consecutive_529_errors,
        },
        heartbeat_tx,
    )
    .await;
    // `with_retry` dropped its sender, so the forwarder ends once it has
    // passed every retry message on.
    let _ = heartbeat_forward.await;

    result.map_err(with_retry_error_to_anyhow)
}

fn apply_retry_context_to_non_streaming_body(
    body: &mut serde_json::Value,
    retry_context: &crate::services::api::with_retry::RetryContext,
) {
    // Maps to CC `executeNonStreamingRequest(...)` `paramsFromContext(context)`:
    // retry attempts can swap the model and shrink `max_tokens` after a context
    // overflow before `adjustParamsForNonStreaming(...)` is applied.
    if let Some(object) = body.as_object_mut() {
        object.insert(
            "model".to_string(),
            serde_json::Value::String(retry_context.model.clone()),
        );
        if let Some(max_tokens_override) = retry_context.max_tokens_override {
            let capped = max_tokens_override.min(MAX_NON_STREAMING_TOKENS as u64);
            object.insert(
                "max_tokens".to_string(),
                serde_json::Value::Number(serde_json::Number::from(capped)),
            );
            if let ThinkingConfig::Enabled { budget_tokens } = &retry_context.thinking_config {
                let adjusted_budget = budget_tokens
                    .unwrap_or(capped.saturating_sub(1) as i64)
                    .min(capped.saturating_sub(1) as i64)
                    .max(1);
                object.insert(
                    "thinking".to_string(),
                    serde_json::json!({ "type": "enabled", "budget_tokens": adjusted_budget }),
                );
            }
        }
    }
}

fn sdk_api_error_to_retryable(
    error: anthropic_sdk::ApiError,
) -> crate::services::api::with_retry::RetryableError {
    // Quota state is read off the error `queryModel`'s outer catch ends with
    // (`claude.ts:2710`, `:2765`), not off each attempt's.
    // Maps to CC `withRetry(...)` inspecting SDK `APIError` / connection / abort
    // classes. The local SDK models those classes as enum variants, so preserve
    // status, headers, and body for retry predicates such as 529 fallback and
    // context-overflow max-token reduction.
    match error {
        anthropic_sdk::ApiError::Connection { message, .. } => {
            crate::services::api::with_retry::RetryableError::Connection(
                crate::services::api::with_retry::ConnectionError {
                    message,
                    code: None,
                    timeout: false,
                },
            )
        }
        anthropic_sdk::ApiError::ConnectionTimeout { message } => {
            crate::services::api::with_retry::RetryableError::Connection(
                crate::services::api::with_retry::ConnectionError {
                    message,
                    code: None,
                    timeout: true,
                },
            )
        }
        anthropic_sdk::ApiError::UserAbort { .. } => {
            crate::services::api::with_retry::RetryableError::Aborted
        }
        anthropic_sdk::ApiError::Sdk(message) => {
            crate::services::api::with_retry::RetryableError::Other(anyhow::anyhow!(message))
        }
        error => crate::services::api::with_retry::RetryableError::Api(
            crate::services::api::with_retry::ApiError {
                status: error.status(),
                message: error.to_string(),
                headers: error.headers().cloned().unwrap_or_default(),
                body: error.body().cloned(),
            },
        ),
    }
}

fn with_retry_error_to_anyhow(
    error: crate::services::api::with_retry::WithRetryError,
) -> anyhow::Error {
    match error {
        crate::services::api::with_retry::WithRetryError::CannotRetry(error) => {
            anyhow::Error::new(error)
        }
        crate::services::api::with_retry::WithRetryError::FallbackTriggered(error) => {
            anyhow::Error::new(error)
        }
    }
}

fn retry_query_source_from_api_source(
    source: &str,
) -> crate::constants::query_source::RetryQuerySource {
    match source {
        "repl_main_thread" => crate::constants::query_source::RetryQuerySource::ReplMainThread,
        "sdk" => crate::constants::query_source::RetryQuerySource::Sdk,
        // Maps to CC `withRetry.ts:68-70` — the set holds `'agent:custom'`,
        // `'agent:default'` and `'agent:builtin'` verbatim, and membership is
        // `FOREGROUND_529_RETRY_SOURCES.has(querySource)`, an EXACT lookup.
        // `'agent:builtin'` therefore never matches a real
        // `agent:builtin:<agentType>` source in CC either; that string reaching
        // `Other(..)` below is the faithful outcome, not a mapping gap. These
        // used to be spelled with underscores, which matched nothing at all
        // once `getQuerySourceForAgent`'s colon strings became reachable.
        "agent:custom" => crate::constants::query_source::RetryQuerySource::AgentCustom,
        "agent:default" => crate::constants::query_source::RetryQuerySource::AgentDefault,
        "agent:builtin" => crate::constants::query_source::RetryQuerySource::AgentBuiltin,
        "compact" => crate::constants::query_source::RetryQuerySource::Compact,
        "hook_agent" => crate::constants::query_source::RetryQuerySource::HookAgent,
        "hook_prompt" => crate::constants::query_source::RetryQuerySource::HookPrompt,
        "verification_agent" => crate::constants::query_source::RetryQuerySource::VerificationAgent,
        "side_question" => crate::constants::query_source::RetryQuerySource::SideQuestion,
        "auto_mode" => crate::constants::query_source::RetryQuerySource::AutoMode,
        "bash_classifier" => crate::constants::query_source::RetryQuerySource::BashClassifier,
        other => crate::constants::query_source::RetryQuerySource::Other(other.to_string()),
    }
}

fn build_non_streaming_request_body(
    model: &str,
    params_builder: impl Fn() -> anyhow::Result<serde_json::Value>,
    max_output_tokens_override: Option<u32>,
) -> anyhow::Result<serde_json::Value> {
    let params = params_builder()?;
    let params: NonStreamingParams = serde_json::from_value(params.clone()).map_err(|error| {
        anyhow::anyhow!("failed to parse non-streaming request params: {error}")
    })?;
    let max_tokens = max_output_tokens_override
        .unwrap_or(MAX_NON_STREAMING_TOKENS)
        .min(MAX_NON_STREAMING_TOKENS);
    let adjusted = adjust_params_for_non_streaming(&params, max_tokens);
    let mut body = serde_json::to_value(adjusted)?;
    let object = body
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("non-streaming request params must serialize to object"))?;
    object.insert(
        "model".to_string(),
        serde_json::Value::String(normalize_model_string_for_api(model)),
    );
    object.insert("stream".to_string(), serde_json::Value::Bool(false));
    Ok(body)
}

// ---------------------------------------------------------------------------
// queryHaiku
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3241-3291
///
/// Convenience wrapper for small/fast model queries (historically Haiku, now
/// may be Sonnet depending on configuration). Uses queryModelWithoutStreaming
/// internally with thinking disabled and no tools.
///
pub async fn query_haiku(
    system_prompt: &SystemPrompt,
    user_prompt: &str,
    output_format: Option<&JsonOutputFormat>,
    options: &Options,
) -> anyhow::Result<AssistantMessage> {
    let messages = single_user_prompt_messages(user_prompt);
    let single_shot_options =
        single_shot_query_options(options, Some(get_small_fast_model()), output_format);

    query_model_without_streaming(
        &messages,
        system_prompt,
        &ThinkingConfig::Disabled,
        &[],
        &single_shot_options,
    )
    .await
}

// ---------------------------------------------------------------------------
// queryWithModel
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/claude.ts:3300-3348
///
/// Generic single-shot model query wrapper. Goes through the full query
/// pipeline including proper authentication, betas, and headers.
///
pub async fn query_with_model(
    system_prompt: &SystemPrompt,
    user_prompt: &str,
    output_format: Option<&JsonOutputFormat>,
    options: &Options,
) -> anyhow::Result<AssistantMessage> {
    let messages = single_user_prompt_messages(user_prompt);
    let single_shot_options = single_shot_query_options(options, None, output_format);

    query_model_without_streaming(
        &messages,
        system_prompt,
        &ThinkingConfig::Disabled,
        &[],
        &single_shot_options,
    )
    .await
}

fn single_user_prompt_messages(user_prompt: &str) -> Vec<Message> {
    // Maps to: CC `queryHaiku(...)` / `queryWithModel(...)` local
    // `messages = [createUserMessage({ content: userPrompt })]`.
    vec![Message::User(crate::types::message::UserMessage {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now(),
        content: vec![crate::types::message::UserContent::Text(
            user_prompt.to_string().into(),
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
    })]
}

fn single_shot_query_options(
    options: &Options,
    model_override: Option<String>,
    output_format: Option<&JsonOutputFormat>,
) -> Options {
    // Maps to: CC wrappers spreading `options`, defaulting
    // `enablePromptCaching` to false, installing `outputFormat`, and using an
    // empty permission context via no local tools. `tool_permission_context`
    // (CC `getToolPermissionContext`) rides the spread unchanged; these
    // single-shot calls pass no local tools, so the serialization-time
    // `Tool.prompt` consumer never fires here.
    let mut next = options.clone();
    if let Some(model) = model_override {
        next.model = model;
    }
    next.enable_prompt_caching = Some(options.enable_prompt_caching.unwrap_or(false));
    next.output_format = output_format.cloned();
    next
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;

    #[test]
    fn api_stream_and_fallback_normalize_plan_before_typed_messages_like_official() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _plan_lock = crate::utils::plans::test_plan_state_lock();
        let dir =
            std::env::temp_dir().join(format!("cometix-normalize-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        let _project = PinnedProjectDir::at(&dir);
        let _local = EnvVarGuard::set("CLAUDE_CODE_ENVIRONMENT_KIND", "");
        let tools = vec![crate::tools::exit_plan_mode_tool::exit_plan_mode_tool_schema()];
        let plan_path = crate::utils::plans::get_plan_file_path(Some("agent-fixture"));
        std::fs::write(&plan_path, "").unwrap();
        let expected = serde_json::json!({"keep":true,"plan":"","planFilePath":plan_path});
        let array = crate::utils::messages::normalize_content_from_api(&[
            serde_json::json!({"type":"tool_use","id":"array","name":"ExitPlanMode","input":["first", {"nested":true}]})
        ], &tools, Some("agent-fixture")).unwrap();
        assert_eq!(
            array[0]["input"],
            serde_json::json!({"0":"first","1":{"nested":true},"plan":"","planFilePath":plan_path})
        );
        let object = crate::utils::messages::normalize_content_from_api(&[
            serde_json::json!({"type":"tool_use","id":"object","name":"ExitPlanMode","input":{"keep":true,"plan":"stale","planFilePath":"old"}})
        ], &tools, Some("agent-fixture")).unwrap();
        assert_eq!(object[0]["input"], expected);

        let mut streamed = ActiveClaudeStreamBlock::ToolUse {
            id: "toolu-stream".into(),
            name: "ExitPlanMode".into(),
            input_json: "{\"keep\":true}".into(),
            is_server: false,
        };
        streamed
            .normalize_api_content(&tools, Some("agent-fixture"))
            .unwrap();
        let Some(ClaudeStreamItem::ToolUse { input, .. }) = streamed.into_item() else {
            panic!("missing tool input")
        };
        assert_eq!(input, expected);
        let response = serde_json::json!({
            "id":"msg-normalized", "type":"message", "role":"assistant", "model":"fixture",
            "content":[{"type":"text","text":""},{"type":"tool_use","id":"toolu-fallback","name":"ExitPlanMode","input":{"keep":true}}],
            "stop_reason":"tool_use", "stop_sequence":null,
            "usage":{"input_tokens":1,"output_tokens":1}
        });
        let assistant = sdk_message_response_to_assistant_message(
            response,
            &tools,
            Some("agent-fixture"),
            None,
        )
        .unwrap();
        assert_eq!(
            assistant.content[0],
            crate::types::message::AssistantContent::Text(String::new().into())
        );
        let crate::types::message::AssistantContent::ToolUse(block) = &assistant.content[1] else {
            panic!("missing normalized fallback tool")
        };
        assert_eq!(block.input, expected);
        // CC messages.ts:2213–2220 → api.ts:685–703: the API projection
        // strips injected fields, while the execution/history and transcript
        // projection retain the plan required by later remote recovery.
        let history = vec![Message::Assistant(assistant.clone())];
        let transcript_before =
            crate::utils::session_storage::typed_messages_as_transcript_values(&history);
        let transcript_path = dir.join("normalized-plan-transcript.jsonl");
        std::fs::write(
            &transcript_path,
            format!(
                "{}\n",
                serde_json::to_string(&transcript_before[0]).unwrap()
            ),
        )
        .unwrap();
        let persisted = crate::utils::json::read_jsonl_file(&transcript_path).unwrap();
        assert_eq!(persisted[0]["message"]["content"][1]["input"], expected);
        let mut options =
            Options::new("claude-sonnet-4-20250514".into(), "repl_main_thread".into());
        options.enable_prompt_caching = Some(false);
        let api_tool = |messages: &[Message], tools: &[Tool]| {
            let params = build_sdk_message_create_params(
                messages,
                &Vec::new(),
                &ThinkingConfig::Disabled,
                tools,
                &options,
            )
            .unwrap();
            let wire = serde_json::to_value(params).unwrap();
            wire["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|message| message["content"].as_array())
                .flatten()
                .find(|block| block["type"] == "tool_use")
                .expect("outbound tool use")
                .clone()
        };
        assert_eq!(
            api_tool(&history, &tools)["input"],
            serde_json::json!({"keep":true})
        );
        assert_eq!(api_tool(&history, &[])["input"], expected);
        assert_eq!(
            crate::utils::session_storage::typed_messages_as_transcript_values(&history),
            transcript_before,
        );
        assert_eq!(
            crate::utils::json::read_jsonl_file(&transcript_path).unwrap(),
            persisted
        );
        let mut named_history = history.clone();
        let Message::Assistant(named) = &mut named_history[0] else {
            unreachable!()
        };
        let crate::types::message::AssistantContent::ToolUse(named) = &mut named.content[1] else {
            unreachable!()
        };
        named.name = "Unknown".into();
        assert_eq!(api_tool(&named_history, &tools)["input"], expected);
        let Message::Assistant(named) = &mut named_history[0] else {
            unreachable!()
        };
        let crate::types::message::AssistantContent::ToolUse(named) = &mut named.content[1] else {
            unreachable!()
        };
        named.name = "ExitAlias".into();
        let mut aliased_tools = tools.clone();
        aliased_tools[0].aliases.push("ExitAlias".into());
        let alias_wire = api_tool(&named_history, &aliased_tools);
        assert_eq!(alias_wire["name"], "ExitPlanMode");
        assert_eq!(alias_wire["input"], serde_json::json!({"keep":true}));
        // Unknown / unavailable tools must not receive the plan corrections.
        let mut unknown = ActiveClaudeStreamBlock::ToolUse {
            id: "unknown".into(),
            name: "ExitPlanMode".into(),
            input_json: "{}".into(),
            is_server: false,
        };
        unknown
            .normalize_api_content(&[], Some("agent-fixture"))
            .unwrap();
        let Some(ClaudeStreamItem::ToolUse { input, .. }) = unknown.into_item() else {
            panic!("missing input")
        };
        assert_eq!(input, serde_json::json!({}));
        crate::utils::plans::clear_plans_directory_cache();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;
    use crate::utils::betas::TOOL_SEARCH_BETA_HEADER_3P;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, PinnedProjectDir, TEST_ENV_LOCK,
    };

    fn wire_test_user_message(text: &str) -> Message {
        Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                text.to_string().into(),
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
    }

    fn wire_test_mcp_tool(server: &str, name: &str) -> Tool {
        Tool {
            name: format!("mcp__{server}__{name}"),
            description: format!("{name} on {server}"),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
            is_mcp: true,
            mcp_info: Some(crate::types::tools::McpToolInfo {
                server_name: server.to_string(),
                tool_name: name.to_string(),
            }),
            ..Default::default()
        }
    }

    /// CC `services/api/claude.ts:1120-1236` builds `filteredTools` — and thus
    /// the `tools` array that goes on the wire — from the `tools` PARAMETER
    /// alone. `options.mcpTools` is declared at `:694` and has no reader
    /// anywhere in CC:
    ///
    /// ```text
    /// ast-grep --lang ts  -p 'options.mcpTools' src/ -> 0
    /// ast-grep --lang tsx -p 'options.mcpTools' src/ -> 0
    /// ast-grep --lang ts  -p 'options.hasPendingMcpServers' \
    ///     src/services/api/claude.ts -> :1142   (control: the form finds reads)
    /// ```
    ///
    /// The port used to chain `options.mcp_tools` onto `tools` here. That value
    /// is the RAW `appState.mcp.tools` (`query.ts:689`) — it never passed
    /// through `assembleToolPool`'s deny filter (`tools.ts:352`) — so the chain
    /// (a) put deny-ruled MCP tools back in front of the model after the pool
    /// had removed them and (b) sent a second copy of every MCP tool the pool
    /// had already included. Nothing downstream de-duplicates: `filtered_tools`
    /// maps 1:1 into `params.tools`, which is what gets serialized.
    #[test]
    fn request_tools_come_only_from_the_tools_parameter_never_from_options_mcp_tools() {
        // What `assemble_tool_pool` hands the query loop: `mcp__untrusted__*`
        // has already been deny-filtered out.
        let assembled_pool = vec![
            Tool {
                name: "Bash".to_string(),
                description: "run a command".to_string(),
                input_schema: serde_json::json!({"type": "object", "properties": {}}),
                ..Default::default()
            },
            wire_test_mcp_tool("trusted", "read_doc"),
        ];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        // What `build_call_model_request` writes (CC `query.ts:689`
        // `mcpTools: appState.mcp.tools`): the raw, unfiltered MCP set.
        options.mcp_tools = vec![
            wire_test_mcp_tool("trusted", "read_doc"),
            wire_test_mcp_tool("untrusted", "read_secret"),
        ];

        let params = build_sdk_message_create_params(
            &[wire_test_user_message("hello")],
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &assembled_pool,
            &options,
        )
        .expect("SDK request params");

        let body = serde_json::to_value(&params).expect("params serialize");
        let names = body["tools"]
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| tool["name"].as_str().unwrap_or_default().to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        assert_eq!(
            names,
            vec!["Bash".to_string(), "mcp__trusted__read_doc".to_string()],
            "the request tool list must be exactly the assembled pool: no \
             deny-filtered MCP tool may re-enter through options.mcp_tools, and \
             no tool may be sent twice"
        );
    }

    #[test]
    fn meta_text_maps_to_anthropic_text_block_without_leaking_local_discriminant() {
        let message = UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::MetaText(
                "internal init prompt".to_string().into(),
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
        };
        let param = user_message_to_message_param(&message, false, false, None);
        let MessageContent::Blocks(blocks) = param.content else {
            panic!("expected content blocks");
        };
        assert_eq!(
            blocks,
            vec![serde_json::json!({"type":"text","text":"internal init prompt"})]
        );
    }

    #[test]
    fn assistant_identity_is_out_of_band_and_previous_request_id_uses_latest_envelope() {
        let timestamp = chrono::Utc::now();
        let identity = crate::types::message::AssistantMessageIdentity {
            request_id: Some("req_latest".to_string()),
            api_message_id: Some("msg_latest".to_string()),
            ..Default::default()
        };
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp,
            content: vec![
                crate::types::message::AssistantContent::Text("answer".to_string().into()),
                crate::types::message::AssistantContent::MessageIdentity(identity),
            ],
            model: Some("claude-test".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        };

        let param = assistant_message_to_message_param(&assistant, true, true, Some("prompt"));
        let MessageContent::Blocks(blocks) = param.content else {
            panic!("assistant should use content blocks");
        };
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], "answer");
        assert_eq!(blocks[0]["cache_control"]["type"], "ephemeral");

        let messages = vec![
            Message::Assistant(AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::AssistantContent::MessageIdentity(
                    crate::types::message::AssistantMessageIdentity {
                        request_id: Some("req_older".to_string()),
                        api_message_id: None,
                        ..Default::default()
                    },
                )],
                model: None,
                stop_reason: None,
                usage: None,
            }),
            Message::Assistant(assistant),
        ];
        assert_eq!(
            get_previous_request_id_from_messages(&messages).as_deref(),
            Some("req_latest")
        );
    }

    #[test]
    fn content_block_stop_creates_distinct_typed_envelopes_with_shared_api_identity() {
        let first = assistant_message_for_completed_block(
            crate::types::message::AssistantContent::Thinking(
                crate::types::message::ThinkingBlockParam::new("reasoning", "sig"),
            ),
            Some("claude-test".to_string()),
            Some("req-shared".to_string()),
            Some("msg-shared".to_string()),
            None,
            Some(crate::types::message::TokenUsage::default()),
        );
        let second = assistant_message_for_completed_block(
            crate::types::message::AssistantContent::Text("answer".to_string().into()),
            Some("claude-test".to_string()),
            Some("req-shared".to_string()),
            Some("msg-shared".to_string()),
            None,
            Some(crate::types::message::TokenUsage::default()),
        );

        assert_ne!(first.uuid, second.uuid);
        assert_eq!(first.request_id(), Some("req-shared"));
        assert_eq!(second.request_id(), Some("req-shared"));
        assert_eq!(first.api_message_id(), Some("msg-shared"));
        assert_eq!(second.api_message_id(), Some("msg-shared"));
        assert_eq!(
            first
                .content
                .iter()
                .filter(|content| !matches!(
                    content,
                    crate::types::message::AssistantContent::MessageIdentity(_)
                ))
                .count(),
            1
        );
        assert_eq!(
            second
                .content
                .iter()
                .filter(|content| !matches!(
                    content,
                    crate::types::message::AssistantContent::MessageIdentity(_)
                ))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn query_model_without_streaming_collector_returns_final_assistant() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        tx.send(QueryModelStreamItem::Content(ClaudeStreamItem::Text(
            "partial".into(),
        )))
        .await
        .unwrap();
        tx.send(QueryModelStreamItem::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Text(
                "final".to_string().into(),
            )],
            model: Some("claude-test".to_string()),
            stop_reason: None,
            usage: None,
        }))
        .await
        .unwrap();
        tx.send(QueryModelStreamItem::AssistantDelta {
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: Some(crate::types::message::TokenUsage {
                output_tokens: 3,
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        drop(tx);

        let message = collect_query_model_stream_to_final_assistant(&mut rx, None)
            .await
            .expect("collector should return final assistant");

        assert_eq!(message.model.as_deref(), Some("claude-test"));
        assert_eq!(
            message.stop_reason,
            Some(crate::types::message::StopReason::EndTurn)
        );
        assert_eq!(
            message.usage.as_ref().map(|usage| usage.output_tokens),
            Some(3)
        );
        assert!(matches!(
            message.content.first(),
            Some(crate::types::message::AssistantContent::Text(text)) if text == "final"
        ));
    }

    #[tokio::test]
    async fn query_model_without_streaming_collector_surfaces_system_error_without_final() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        tx.send(QueryModelStreamItem::SystemError(SystemApiErrorMessage {
            content: "API Error".to_string(),
            api_error: "invalid_request".to_string(),
            error: "invalid_request".to_string(),
            error_details: Some("raw details".to_string()),
        }))
        .await
        .unwrap();
        drop(tx);

        let error = collect_query_model_stream_to_final_assistant(&mut rx, None)
            .await
            .expect_err("collector should return system error");

        assert!(error.to_string().contains("API Error"));
        assert!(error.to_string().contains("raw details"));
    }

    /// CC `claude.ts:741-748`: a user abort yields nothing, so an empty stream
    /// is `APIUserAbortError` when the signal is aborted and `No assistant
    /// message found` otherwise.
    #[tokio::test]
    async fn query_model_without_streaming_collector_reports_an_abort_like_official() {
        let controller = crate::tool::AbortController::default();
        for aborted in [false, true] {
            if aborted {
                controller.abort();
            }
            let (tx, mut rx) = tokio::sync::mpsc::channel::<QueryModelStreamItem>(1);
            drop(tx);
            let signal = controller.signal();
            let error = collect_query_model_stream_to_final_assistant(&mut rx, Some(&signal))
                .await
                .expect_err("an empty stream has no assistant");
            assert_eq!(
                crate::utils::errors::is_abort_error(&error),
                aborted,
                "{error}"
            );
        }
    }

    #[test]
    fn add_cache_breakpoints_cached_mc_inserts_cache_edits_and_references_like_official() {
        let user = crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::ToolResult(
                crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("tool-1".to_string()),
                    content: "tool output".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: None,
                },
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
        };
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Text(
                "final prompt marker".to_string().into(),
            )],
            model: None,
            stop_reason: None,
            usage: None,
        };
        let cache_edits = CachedMcEditsBlock::delete_refs(["tool-1"]);
        let refs = vec![MessageRef::User(&user), MessageRef::Assistant(&assistant)];

        let result = add_cache_breakpoints(
            &refs,
            true,
            Some("prompt"),
            true,
            Some(&cache_edits),
            &[],
            false,
        );

        let MessageContent::Blocks(user_blocks) = &result[0].content else {
            panic!("user message should use array content");
        };
        assert_eq!(user_blocks[0]["type"], "tool_result");
        assert_eq!(user_blocks[0]["cache_reference"], "tool-1");
        assert_eq!(user_blocks[1]["type"], "cache_edits");
        assert_eq!(user_blocks[1]["edits"][0]["cache_reference"], "tool-1");
        assert_eq!(
            user_blocks[2],
            serde_json::json!({ "type": "text", "text": "." })
        );
        let (sdk_compatible, changed) = strip_private_cache_extensions_for_sdk(&result);
        assert!(changed);
        local_message_param_to_sdk(&sdk_compatible[0])
            .expect("adapter must strip private fields before stable SDK conversion");
        let MessageContent::Blocks(sdk_blocks) = &sdk_compatible[0].content else {
            panic!("SDK-compatible message should use array content");
        };
        assert!(sdk_blocks[0].get("cache_reference").is_none());
        assert!(
            !sdk_blocks
                .iter()
                .any(|block| block.get("type").and_then(JsonValue::as_str) == Some("cache_edits"))
        );

        let MessageContent::Blocks(assistant_blocks) = &result[1].content else {
            panic!("assistant message should use array content");
        };
        assert!(assistant_blocks[0].get("cache_control").is_some());
    }

    /// CC sends the messages as it built them (`claude.ts:1822-1834`): a
    /// block the SDK's typed request params do not describe, such as the
    /// Files API image an SDK host sends, goes in the body as it is, where
    /// converting to the typed params failed the request.
    #[test]
    fn a_block_the_typed_request_params_do_not_describe_is_sent_as_it_is() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        let image = serde_json::json!(
            {"type": "image", "source": {"type": "file", "file_id": "file_1"}}
        );
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::UserContent::from_content_block(image.clone(), false),
                crate::types::message::UserContent::Text("what is this".to_string().into()),
            ],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let plan = build_sdk_message_create_plan(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("the request is planned");
        let mut request_options = anthropic_sdk::RequestOptions::default();
        apply_sdk_private_body_overrides(&mut request_options, &plan.private_body_overrides);
        let mut sent = serde_json::to_value(&plan.params).unwrap();
        request_options.apply_json_body_patches(&mut sent).unwrap();
        let blocks = sent["messages"][0]["content"].as_array().unwrap();
        assert!(blocks.contains(&image), "{sent}");
    }

    #[test]
    fn sdk_request_adapter_overlays_private_cached_mc_blocks_without_widening_sdk_types() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        let messages = vec![
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "use the tool".to_string().into(),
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
            }),
            // Two responses, each with its own `message.id`: rows sharing
            // one (or both lacking one) merge across the tool result.
            Message::Assistant(assistant_message_for_completed_block(
                crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("tool-1".to_string()),
                        name: "Example".to_string(),
                        input: serde_json::json!({}),
                    },
                ),
                None,
                None,
                Some("msg_tool".to_string()),
                Some(crate::types::message::StopReason::ToolUse),
                None,
            )),
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::ToolResult(
                    crate::types::message::ToolResult {
                        tool_use_id: crate::types::ids::ToolUseId("tool-1".to_string()),
                        content: "tool output".to_string(),
                        is_error: false,
                        content_blocks: Vec::new(),
                        tool_use_result: None,
                    },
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
            }),
            Message::Assistant(assistant_message_for_completed_block(
                crate::types::message::AssistantContent::Text("continue".to_string().into()),
                None,
                None,
                Some("msg_continue".to_string()),
                None,
                None,
            )),
        ];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        options.cached_mc_new_cache_edits = Some(CachedMcEditsBlock::delete_refs(["tool-1"]));

        let plan = build_sdk_message_create_plan(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK request plan");
        // The typed params carry no messages: they all go as the body patch.
        let typed_body = serde_json::to_value(&plan.params).expect("typed body serialize");
        assert_eq!(typed_body["messages"], serde_json::json!([]));

        let effective_body =
            sdk_message_body_with_private_overrides(&plan.params, &plan.private_body_overrides)
                .expect("effective body serialize");
        let effective_blocks = effective_body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        assert!(effective_blocks.iter().any(|block| {
            block.get("cache_reference").and_then(JsonValue::as_str) == Some("tool-1")
        }));
        assert!(
            effective_blocks
                .iter()
                .any(|block| block["type"] == "cache_edits")
        );

        let mut request_options = anthropic_sdk::RequestOptions::default();
        apply_sdk_private_body_overrides(&mut request_options, &plan.private_body_overrides);
        assert!(
            request_options
                .json_body_patches
                .iter()
                .any(|patch| matches!(
                    patch,
                    anthropic_sdk::JsonBodyPatch::Set { path, .. } if path == "messages"
                ))
        );
    }

    #[test]
    fn add_cache_breakpoints_cached_mc_deduplicates_pinned_and_new_edits() {
        let user = crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        };
        let pinned = CachedMcPinnedEdit {
            user_message_index: 0,
            block: CachedMcEditsBlock::delete_refs(["tool-1"]),
        };
        let new_edits = CachedMcEditsBlock::delete_refs(["tool-1", "tool-2"]);
        let refs = vec![MessageRef::User(&user)];

        let result =
            add_cache_breakpoints(&refs, false, None, true, Some(&new_edits), &[pinned], false);

        let MessageContent::Blocks(user_blocks) = &result[0].content else {
            panic!("user message should use array content");
        };
        assert_eq!(user_blocks[0]["type"], "cache_edits");
        assert_eq!(user_blocks[0]["edits"].as_array().unwrap().len(), 1);
        assert_eq!(user_blocks[0]["edits"][0]["cache_reference"], "tool-1");
        assert_eq!(user_blocks[1]["type"], "cache_edits");
        assert_eq!(user_blocks[1]["edits"].as_array().unwrap().len(), 1);
        assert_eq!(user_blocks[1]["edits"][0]["cache_reference"], "tool-2");
        assert_eq!(user_blocks[2]["type"], "text");
    }

    #[test]
    fn cached_mc_body_blocks_are_first_party_repl_only_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");

        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.cached_mc_new_cache_edits = Some(CachedMcEditsBlock::delete_refs(["tool-1"]));
        assert!(should_use_cached_mc_for_request(&options));

        options.query_source = "sdk".to_string();
        assert!(!should_use_cached_mc_for_request(&options));

        options.query_source = "repl_main_thread".to_string();
        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        assert!(!should_use_cached_mc_for_request(&options));
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
    }

    // -- Direct API tool schema adapter --

    #[test]
    fn production_thinking_config_matches_official_env_and_settings_precedence() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("MAX_THINKING_TOKENS");
        crate::utils::process_env::remove("CLAUDE_CODE_THINKING");
        crate::utils::process_env::remove("COMETIX_THINKING");

        let mut settings = crate::utils::settings::types::SettingsJson::default();
        assert!(matches!(
            production_thinking_config_from_env_and_settings(&settings),
            ThinkingConfig::Adaptive
        ));

        // CC uses settings.alwaysThinkingEnabled, not GlobalConfig.thinking_enabled.
        settings.always_thinking_enabled = Some(false);
        assert!(matches!(
            production_thinking_config_from_env_and_settings(&settings),
            ThinkingConfig::Disabled
        ));

        crate::utils::process_env::set("MAX_THINKING_TOKENS", "2048");
        assert!(matches!(
            production_thinking_config_from_env_and_settings(&settings),
            ThinkingConfig::Enabled {
                budget_tokens: Some(2048)
            }
        ));
        crate::utils::process_env::set("MAX_THINKING_TOKENS", "0");
        assert!(matches!(
            production_thinking_config_from_env_and_settings(
                &crate::utils::settings::types::SettingsJson::default()
            ),
            ThinkingConfig::Disabled
        ));
        crate::utils::process_env::remove("MAX_THINKING_TOKENS");
    }

    #[test]
    fn adaptive_thinking_downgrades_to_budget_for_non_adaptive_sonnet4() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "think".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.max_output_tokens_override = Some(4096);

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Adaptive,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(value["thinking"]["type"], serde_json::json!("enabled"));
        assert_eq!(value["thinking"]["budget_tokens"], serde_json::json!(4095));
    }

    #[test]
    fn sdk_params_send_default_temperature_only_when_thinking_disabled_like_official() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let disabled = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let disabled_value = serde_json::to_value(disabled).expect("params serialize");
        assert_eq!(disabled_value["temperature"], serde_json::json!(1.0));

        let enabled = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Enabled {
                budget_tokens: Some(1024),
            },
            &[],
            &options,
        )
        .expect("SDK params build");
        let enabled_value = serde_json::to_value(enabled).expect("params serialize");
        assert!(enabled_value.get("temperature").is_none());
    }

    /// Pins the env inputs of CC `claude.ts:1358-1369` system prompt
    /// assembly and `splitSysPromptPrefix`: the provider picks the CLI prefix
    /// and gates global cache scope, `DISABLE_EXPERIMENTAL_BETAS` gates it too,
    /// and an unset `CLAUDE_CODE_ATTRIBUTION_HEADER` keeps Cometix's billing
    /// header off.
    fn pin_system_prompt_assembly_env() -> [EnvVarGuard; 5] {
        [
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"),
            EnvVarGuard::unset("CLAUDE_CODE_ATTRIBUTION_HEADER"),
        ]
    }

    fn system_block_texts(body: &JsonValue) -> Vec<&str> {
        body["system"]
            .as_array()
            .expect("system is a block array")
            .iter()
            .map(|block| block["text"].as_str().expect("text block"))
            .collect()
    }

    #[test]
    fn sdk_params_use_system_prompt_blocks_with_cache_control_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = pin_system_prompt_assembly_env();
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        let system_prompt = vec!["System A".to_string(), "System B".to_string()];

        let params = build_sdk_message_create_params(
            &messages,
            &system_prompt,
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        // No boundary marker, so CC `utils/api.ts:411-433` default mode: the
        // CLI prefix is its own org block, the rest is joined into another.
        let prefix = crate::constants::system::get_cli_sysprompt_prefix(false, false);
        assert_eq!(
            system_block_texts(&value),
            vec![prefix, "System A\n\nSystem B"]
        );
        for block in value["system"].as_array().unwrap() {
            assert_eq!(block["type"], serde_json::json!("text"));
            assert_eq!(
                block["cache_control"]["type"],
                serde_json::json!("ephemeral")
            );
            assert!(block["cache_control"].get("scope").is_none());
        }
    }

    #[test]
    fn sdk_request_adapter_preserves_global_system_prompt_cache_scope() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = pin_system_prompt_assembly_env();
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        let system_prompt = vec![
            "static".to_string(),
            crate::constants::prompts::SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string(),
            "dynamic".to_string(),
        ];

        let plan = build_sdk_message_create_plan(
            &messages,
            &system_prompt,
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value =
            sdk_message_body_with_private_overrides(&plan.params, &plan.private_body_overrides)
                .expect("effective body serialize");

        // First party with a boundary marker, so CC `utils/api.ts:361-405`
        // global mode: prefix uncached, static global, dynamic uncached.
        let prefix = crate::constants::system::get_cli_sysprompt_prefix(false, false);
        assert_eq!(
            system_block_texts(&value),
            vec![prefix, "static", "dynamic"]
        );
        assert!(value["system"][0].get("cache_control").is_none());
        assert_eq!(
            value["system"][1]["cache_control"]["scope"],
            serde_json::json!("global")
        );
        assert!(value["system"][2].get("cache_control").is_none());

        // The SDK's `CacheControlEphemeral` has no `scope`, so the send path
        // must overlay the same scoped blocks onto the request body.
        let mut request_options = anthropic_sdk::RequestOptions::default();
        apply_sdk_private_body_overrides(&mut request_options, &plan.private_body_overrides);
        assert!(
            request_options
                .json_body_patches
                .iter()
                .any(|patch| matches!(
                    patch,
                    anthropic_sdk::JsonBodyPatch::Set { path, value: system }
                        if path == "system" && *system == value["system"]
                ))
        );
    }

    #[test]
    fn sdk_params_skip_global_system_prompt_cache_when_mcp_tool_cache_marker_is_needed() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = pin_system_prompt_assembly_env();
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        let tools = vec![crate::types::tools::Tool {
            name: "mcp__server__tool".to_string(),
            description: "MCP tool".to_string(),
            input_schema: serde_json::json!({"type":"object","properties":{}}),
            is_mcp: true,
            strict: Some(true),
            ..Default::default()
        }];

        let system_prompt = vec![
            "static".to_string(),
            crate::constants::prompts::SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string(),
            "dynamic".to_string(),
        ];

        let params = build_sdk_message_create_params(
            &messages,
            &system_prompt,
            &ThinkingConfig::Disabled,
            &tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        // A non-deferred MCP tool sets `needsToolBasedCacheMarker`
        // (`claude.ts:1212-1214`), so CC `utils/api.ts:326-359` tool-based
        // mode: boundary dropped, prefix and the joined rest are org blocks.
        let prefix = crate::constants::system::get_cli_sysprompt_prefix(false, false);
        assert_eq!(
            system_block_texts(&value),
            vec![prefix, "static\n\ndynamic"]
        );
        for block in value["system"].as_array().unwrap() {
            assert_eq!(
                block["cache_control"]["type"],
                serde_json::json!("ephemeral")
            );
            assert!(block["cache_control"].get("scope").is_none());
        }
    }

    #[test]
    fn assistant_thinking_replays_signature_in_sdk_params() {
        // Maps to CC `assistantMessageToMessageParam` spreading thinking blocks
        // (including signature, possibly "") into the next request. The text
        // sibling keeps the row from being an orphaned thinking-only message,
        // which normalization drops (`messages.ts:2311`).
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::AssistantContent::Thinking(
                    crate::types::message::ThinkingBlockParam::new("internal reasoning", "sig_abc"),
                ),
                crate::types::message::AssistantContent::Text("answer".to_string().into()),
            ],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("thinking with signature must convert");
        let value = serde_json::to_value(params).expect("params serialize");
        assert_eq!(
            value["messages"][0]["content"][0]["type"],
            serde_json::json!("thinking")
        );
        assert_eq!(
            value["messages"][0]["content"][0]["thinking"],
            serde_json::json!("internal reasoning")
        );
        assert_eq!(
            value["messages"][0]["content"][0]["signature"],
            serde_json::json!("sig_abc")
        );
    }

    #[test]
    fn assistant_thinking_empty_signature_still_converts() {
        // CC initializes signature to "" when signature_delta never arrives.
        // The text sibling keeps the row from being an orphaned thinking-only
        // message.
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::AssistantContent::Thinking(
                    crate::types::message::ThinkingBlockParam::new("internal reasoning", ""),
                ),
                crate::types::message::AssistantContent::Text("answer".to_string().into()),
            ],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("empty signature must still convert like CC");
        let value = serde_json::to_value(params).expect("params serialize");
        assert_eq!(
            value["messages"][0]["content"][0]["signature"],
            serde_json::json!("")
        );
    }

    #[test]
    fn assistant_redacted_thinking_preserves_data_in_sdk_params() {
        // The text sibling keeps the row from being an orphaned thinking-only
        // message, which normalization drops (`messages.ts:2311`).
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::AssistantContent::RedactedThinking {
                    data: "encrypted-thinking-payload".to_string(),
                },
                crate::types::message::AssistantContent::Text("answer".to_string().into()),
            ],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        assert_eq!(
            value["messages"][0]["content"][0]["type"],
            serde_json::json!("redacted_thinking")
        );
        assert_eq!(
            value["messages"][0]["content"][0]["data"],
            serde_json::json!("encrypted-thinking-payload")
        );
    }

    #[test]
    fn assistant_server_tool_use_preserves_content_in_sdk_params() {
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::AssistantContent::ServerToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("srvu_123".to_string()),
                        name: "web_search".to_string(),
                        input: serde_json::json!({"query": "rust"}),
                    },
                ),
                crate::types::message::AssistantContent::WebSearchToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("srvu_123".to_string()),
                    content: serde_json::json!([
                        {
                            "type": "web_search_result",
                            "encrypted_content": "encrypted",
                            "title": "Rust",
                            "url": "https://www.rust-lang.org"
                        }
                    ]),
                },
            ],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        assert_eq!(
            value["messages"][0]["content"][0]["type"],
            serde_json::json!("server_tool_use")
        );
        assert_eq!(
            value["messages"][0]["content"][0]["id"],
            serde_json::json!("srvu_123")
        );
        assert_eq!(
            value["messages"][0]["content"][0]["input"]["query"],
            serde_json::json!("rust")
        );
        assert_eq!(
            value["messages"][0]["content"][1]["type"],
            serde_json::json!("web_search_tool_result")
        );
        assert_eq!(
            value["messages"][0]["content"][1]["tool_use_id"],
            serde_json::json!("srvu_123")
        );
    }

    #[test]
    fn sdk_params_normalize_model_string_for_api_like_official() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514[1m]".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["model"],
            serde_json::json!("claude-sonnet-4-20250514")
        );
    }

    #[test]
    fn sdk_params_append_extra_and_advisor_tool_schemas_like_official() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "use server tools".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.extra_tool_schemas = Some(vec![serde_json::json!({
            "type": "experimental_server_tool_20260701",
            "name": "experimental",
            "model": "claude-sonnet-4-20250514"
        })]);
        options.advisor_model = Some("claude-opus-4-20250514".to_string());

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let api_tools = value["tools"].as_array().expect("tools should serialize");

        assert!(api_tools.iter().any(|tool| {
            tool.get("name").and_then(|value| value.as_str()) == Some("experimental")
                && tool.get("type").and_then(|value| value.as_str())
                    == Some("experimental_server_tool_20260701")
        }));
        assert!(api_tools.iter().any(|tool| {
            tool.get("name").and_then(|value| value.as_str()) == Some("advisor")
                && tool.get("type").and_then(|value| value.as_str()) == Some("advisor_20260301")
                && tool.get("model").and_then(|value| value.as_str())
                    == Some("claude-opus-4-20250514")
        }));
    }

    #[test]
    fn sdk_params_preserve_tool_choice_like_official() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "use bash".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.tool_choice = Some(serde_json::json!({
            "type": "tool",
            "name": "Bash",
            "disable_parallel_tool_use": true
        }));

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(value["tool_choice"]["type"], serde_json::json!("tool"));
        assert_eq!(value["tool_choice"]["name"], serde_json::json!("Bash"));
        assert_eq!(
            value["tool_choice"]["disable_parallel_tool_use"],
            serde_json::json!(true)
        );
    }

    #[test]
    fn sdk_params_add_cache_breakpoint_to_last_message_like_official() {
        let timestamp = chrono::Utc::now();
        let messages = vec![
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::UserContent::Text(
                    "one".to_string().into(),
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
            }),
            Message::Assistant(AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::AssistantContent::Text(
                    "two".to_string().into(),
                )],
                model: Some("claude-sonnet-4-20250514".to_string()),
                stop_reason: Some(crate::types::message::StopReason::EndTurn),
                usage: None,
            }),
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::UserContent::Text(
                    "three".to_string().into(),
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
            }),
        ];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        options.skip_cache_write = Some(false);

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert!(
            value["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert!(
            value["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            value["messages"][2]["content"][0]["cache_control"]["type"],
            serde_json::json!("ephemeral")
        );
    }

    #[test]
    fn sdk_params_skip_cache_write_moves_breakpoint_to_second_last_message_like_official() {
        let timestamp = chrono::Utc::now();
        let messages = vec![
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::UserContent::Text(
                    "one".to_string().into(),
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
            }),
            Message::Assistant(AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::AssistantContent::Text(
                    "two".to_string().into(),
                )],
                model: Some("claude-sonnet-4-20250514".to_string()),
                stop_reason: Some(crate::types::message::StopReason::EndTurn),
                usage: None,
            }),
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp,
                content: vec![crate::types::message::UserContent::Text(
                    "three".to_string().into(),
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
            }),
        ];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(true);
        options.skip_cache_write = Some(true);

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert!(
            value["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(
            value["messages"][1]["content"][0]["cache_control"]["type"],
            serde_json::json!("ephemeral")
        );
        assert!(
            value["messages"][2]["content"][0]
                .get("cache_control")
                .is_none()
        );

        // With one message, `messages.length - 2` is -1: no message has the
        // breakpoint (`claude.ts:3089-3090`).
        let value = build_sdk_message_create_params(
            &messages[..1],
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        assert_eq!(
            value["messages"][0]["content"],
            serde_json::json!([{"type": "text", "text": "one"}])
        );
    }

    #[test]
    fn sdk_params_normalize_adjacent_roles_before_request_like_official() {
        let messages = vec![
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "one".to_string().into(),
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
            }),
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "two".to_string().into(),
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
            }),
        ];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        // CC messages.ts:2505-2518 appends a newline to the A text block.
        // The old assertion encoded the missing joinTextAtSeam call.
        assert_eq!(value["messages"].as_array().unwrap().len(), 1);
        assert_eq!(
            value["messages"][0]["content"][0]["text"],
            serde_json::json!("one\n")
        );
        assert_eq!(
            value["messages"][0]["content"][1]["text"],
            serde_json::json!("two")
        );
    }

    /// CC `utils/messages.ts:2201-2238`: `caller` is a field of the tool_use
    /// block, not of its input; a `caller` key a tool's input carries is sent
    /// as it is.
    #[test]
    fn sdk_params_keep_a_caller_key_in_tool_input_like_official() {
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::ToolUse(
                crate::types::message::ToolUseBlock {
                    id: crate::types::ids::ToolUseId("toolu_caller".to_string()),
                    name: "Bash".to_string(),
                    input: serde_json::json!({
                        "command": "echo hi",
                        "caller": "ToolSearch"
                    }),
                },
            )],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::ToolUse),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["messages"][0]["content"][0]["input"],
            serde_json::json!({"command": "echo hi", "caller": "ToolSearch"})
        );
    }

    #[test]
    fn sdk_params_strip_advisor_blocks_like_official_without_beta() {
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Advisor {
                tool_use_id: crate::types::ids::ToolUseId("toolu_advisor".to_string()),
                content: crate::types::message::AdvisorResult::Result {
                    text: "private advisor output".to_string(),
                },
            }],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["messages"][0]["content"][0]["text"],
            serde_json::json!("[Advisor response]")
        );
        // CC's placeholder has `citations: []` (`utils/messages.ts:5488`).
        assert_eq!(
            value["messages"][0]["content"][0]["citations"],
            serde_json::json!([])
        );
        assert_ne!(
            value["messages"][0]["content"][0]["text"],
            serde_json::json!("private advisor output")
        );
    }

    #[test]
    fn sdk_params_preserve_advisor_blocks_when_advisor_beta_is_sent() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("ANTHROPIC_BETAS");
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Advisor {
                tool_use_id: crate::types::ids::ToolUseId("toolu_advisor".to_string()),
                content: crate::types::message::AdvisorResult::Result {
                    text: "private advisor output".to_string(),
                },
            }],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.advisor_model = Some("claude-opus-4-20250514".to_string());

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        // CC ships the block whole under the beta header
        // (`claude.ts:1303-1306`); as the last block, and not a thinking one,
        // it takes the cache breakpoint (`claude.ts:656-666`).
        assert_eq!(
            value["messages"][0]["content"][0],
            serde_json::json!({
                "type": "advisor_tool_result",
                "tool_use_id": "toolu_advisor",
                "content": {"type": "advisor_result", "text": "private advisor output"},
                "cache_control": {"type": "ephemeral"}
            })
        );
    }

    /// A redacted result goes back whole as well, its encrypted payload with
    /// it (`claude.ts:1303-1306`).
    #[test]
    fn sdk_params_send_a_redacted_advisor_result_whole_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("ANTHROPIC_BETAS");
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Advisor {
                tool_use_id: crate::types::ids::ToolUseId("toolu_advisor".to_string()),
                content: crate::types::message::AdvisorResult::Redacted {
                    encrypted_content: "AAAA".to_string(),
                },
            }],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.advisor_model = Some("claude-opus-4-20250514".to_string());

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["messages"][0]["content"][0],
            serde_json::json!({
                "type": "advisor_tool_result",
                "tool_use_id": "toolu_advisor",
                "content": {"type": "advisor_redacted_result", "encrypted_content": "AAAA"},
                "cache_control": {"type": "ephemeral"}
            })
        );
    }

    /// CC sends a block back as it holds it (`utils/messages.ts:2241`): a
    /// block kept as it came goes back with its keys, in their order, its
    /// `null`s with them.
    #[test]
    fn sdk_params_send_a_kept_block_back_as_it_came() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("ANTHROPIC_BETAS");
        let kept = r#"{"type":"compaction","content":"earlier turns","z_new":null,"a_new":[1]}"#;
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                crate::types::message::AssistantContent::Raw(serde_json::from_str(kept).unwrap()),
                crate::types::message::AssistantContent::Text("after".into()),
            ],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let value = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");

        assert_eq!(
            serde_json::to_string(&value["messages"][0]["content"][0]).unwrap(),
            kept
        );
    }

    /// An advisor result the typed shape cannot hold is kept as it came, so
    /// it follows CC's rule as it is: sent back whole under the advisor beta,
    /// stripped without it (`claude.ts:1303-1306`).
    #[test]
    fn sdk_params_treat_a_kept_advisor_block_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("ANTHROPIC_BETAS");
        let kept = serde_json::json!(
            {"type": "advisor_tool_result", "tool_use_id": "srvtoolu_a", "content": {"k": 1}}
        );
        let messages = vec![Message::Assistant(AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::AssistantContent::Raw(kept.clone())],
            model: Some("claude-sonnet-4-20250514".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        })];
        let build = |options: &Options| {
            build_sdk_message_create_params(
                &messages,
                &Vec::new(),
                &ThinkingConfig::Disabled,
                &[],
                options,
            )
            .expect("SDK params build")
        };
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        assert_eq!(
            build(&options)["messages"][0]["content"][0]["text"],
            "[Advisor response]"
        );
        options.advisor_model = Some("claude-opus-4-20250514".to_string());
        let mut sent = kept;
        sent["cache_control"] = serde_json::json!({"type": "ephemeral"});
        assert_eq!(build(&options)["messages"][0]["content"][0], sent);
    }

    #[test]
    fn sdk_params_repair_missing_tool_result_pairing_like_official() {
        let messages = vec![
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "run it".to_string().into(),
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
            }),
            Message::Assistant(AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("toolu_missing".to_string()),
                        name: "Bash".to_string(),
                        input: serde_json::json!({"command": "echo hi"}),
                    },
                )],
                model: Some("claude-sonnet-4-20250514".to_string()),
                stop_reason: Some(crate::types::message::StopReason::ToolUse),
                usage: None,
            }),
        ];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(value["messages"].as_array().unwrap().len(), 3);
        assert_eq!(
            value["messages"][2]["content"][0]["type"],
            serde_json::json!("tool_result")
        );
        assert_eq!(
            value["messages"][2]["content"][0]["tool_use_id"],
            serde_json::json!("toolu_missing")
        );
        assert_eq!(
            value["messages"][2]["content"][0]["content"],
            serde_json::json!(crate::utils::messages::SYNTHETIC_TOOL_RESULT_PLACEHOLDER)
        );
        assert_eq!(
            value["messages"][2]["content"][0]["is_error"],
            serde_json::json!(true)
        );
    }

    /// CC `claude.ts:1266` with `messages.ts:1535-1612`: the messages are
    /// normalized against the request's tools, so a `tool_reference` to a
    /// tool not in the request leaves its result, and a result left with
    /// nothing gets the placeholder (no turn boundary follows).
    #[test]
    fn sdk_params_strip_tool_references_to_tools_not_in_the_request_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _mode = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
        let messages = vec![
            Message::Assistant(AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::ToolUse(
                    crate::types::message::ToolUseBlock {
                        id: crate::types::ids::ToolUseId("toolu_tool_search".to_string()),
                        name: "ToolSearch".to_string(),
                        input: serde_json::json!({"query": "select:Read"}),
                    },
                )],
                model: Some("claude-sonnet-4-20250514".to_string()),
                stop_reason: Some(crate::types::message::StopReason::ToolUse),
                usage: None,
            }),
            Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::ToolResult(
                    crate::types::message::ToolResult {
                        tool_use_id: crate::types::ids::ToolUseId("toolu_tool_search".to_string()),
                        content: serde_json::json!({"matches": ["Read"]}).to_string(),
                        is_error: false,
                        content_blocks: vec![
                            crate::types::message::ToolResultContentBlock::ToolReference {
                                tool_name: "Read".to_string(),
                            },
                        ],
                        tool_use_result: None,
                    },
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
            }),
        ];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = Some(false);

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["messages"][1]["content"],
            serde_json::json!([{
                "type": "tool_result",
                "tool_use_id": "toolu_tool_search",
                "content": [{
                    "type": "text",
                    "text": "[Tool references removed - tools no longer available]",
                }],
                "is_error": false,
            }]),
            "messages={}",
            value["messages"]
        );
    }

    /// CC `claude.ts:1266` with `messages.ts:2213-2224`: tool_use inputs are
    /// normalized against the request's own tools. A deferred tool not yet
    /// discovered is not in a request with tool search on, so its recorded
    /// input goes as it is (ExitPlanMode keeps `plan`); a request without
    /// tool search sends the tool and normalizes the field away.
    #[test]
    fn sdk_params_normalize_tool_input_only_for_tools_in_the_request_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _mode = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
        let mut planned = crate::utils::messages::create_assistant_message(String::new());
        planned.content = vec![crate::types::message::AssistantContent::ToolUse(
            crate::types::message::ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_exit".to_string()),
                name: "ExitPlanMode".to_string(),
                input: serde_json::json!({"plan": "body", "keep": true}),
            },
        )];
        let mut done = crate::utils::messages::create_user_message(String::new());
        done.content = vec![crate::types::message::UserContent::ToolResult(
            crate::types::message::ToolResult {
                tool_use_id: crate::types::ids::ToolUseId("toolu_exit".to_string()),
                content: "ok".to_string(),
                is_error: false,
                content_blocks: Vec::new(),
                tool_use_result: None,
            },
        )];
        let messages = vec![
            Message::User(crate::utils::messages::create_user_message(
                "plan it".to_string(),
            )),
            Message::Assistant(planned),
            Message::User(done),
        ];
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::exit_plan_mode_tool::exit_plan_mode_tool_schema(),
        ];
        let input = |model: &str| {
            let params = build_sdk_message_create_params(
                &messages,
                &Vec::new(),
                &ThinkingConfig::Disabled,
                &tools,
                &Options::new(model.to_string(), "repl_main_thread".to_string()),
            )
            .expect("SDK params build");
            let value = serde_json::to_value(params).expect("params serialize");
            value["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .find(|message| message["role"] == "assistant")
                .expect("the assistant")["content"][0]["input"]
                .clone()
        };

        assert_eq!(
            input("claude-sonnet-4-20250514"),
            serde_json::json!({"plan": "body", "keep": true})
        );
        assert_eq!(
            input("claude-3-5-haiku-latest"),
            serde_json::json!({"keep": true})
        );
    }

    /// CC `messages.ts:2099-2184` with `claude.ts:1269-1297`: with tool search
    /// on, a reference to a discovered tool stays and a "Tool loaded." text
    /// follows the results. A model without tool search loses the reference
    /// to the placeholder at request time, after the boundary went in.
    #[test]
    fn sdk_params_keep_or_strip_tool_references_by_tool_search_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _mode = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
        let mut search = crate::utils::messages::create_assistant_message(String::new());
        search.content = vec![crate::types::message::AssistantContent::ToolUse(
            crate::types::message::ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_search".to_string()),
                name: "ToolSearch".to_string(),
                input: serde_json::json!({"query": "select:WebFetch", "max_results": 5}),
            },
        )];
        let mut found = crate::utils::messages::create_user_message(String::new());
        found.content = vec![crate::types::message::UserContent::ToolResult(
            crate::types::message::ToolResult {
                tool_use_id: crate::types::ids::ToolUseId("toolu_search".to_string()),
                content: "{}".to_string(),
                is_error: false,
                content_blocks: vec![
                    crate::types::message::ToolResultContentBlock::ToolReference {
                        tool_name: "WebFetch".to_string(),
                    },
                ],
                tool_use_result: None,
            },
        )];
        let messages = vec![
            Message::User(crate::utils::messages::create_user_message(
                "fetch something".to_string(),
            )),
            Message::Assistant(search),
            Message::User(found),
        ];
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];
        let results = |model: &str| {
            let mut options = Options::new(model.to_string(), "repl_main_thread".to_string());
            options.enable_prompt_caching = Some(false);
            let params = build_sdk_message_create_params(
                &messages,
                &Vec::new(),
                &ThinkingConfig::Disabled,
                &tools,
                &options,
            )
            .expect("SDK params build");
            let value = serde_json::to_value(params).expect("params serialize");
            value["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .find(|message| message.to_string().contains("\"tool_result\""))
                .expect("the tool results")["content"]
                .clone()
        };
        let boundary = serde_json::json!({"type": "text", "text": "Tool loaded."});

        assert_eq!(
            results("claude-sonnet-4-20250514"),
            serde_json::json!([
                {
                    "type": "tool_result",
                    "tool_use_id": "toolu_search",
                    "content": [{"type": "tool_reference", "tool_name": "WebFetch"}],
                    "is_error": false,
                },
                boundary,
            ])
        );
        assert_eq!(
            results("claude-3-5-haiku-latest"),
            serde_json::json!([
                {
                    "type": "tool_result",
                    "tool_use_id": "toolu_search",
                    "content": [{
                        "type": "text",
                        "text": "[Tool references removed - tool search not enabled]",
                    }],
                    "is_error": false,
                },
                boundary,
            ])
        );
    }

    #[test]
    fn sdk_params_strip_excess_media_items_before_request_like_official() {
        let images = (0..(API_MAX_MEDIA_PER_REQUEST + 2))
            .map(|_| crate::types::message::UserContent::Image {
                media_type: "image/png".to_string(),
                data: "AA==".to_string(),
            })
            .collect::<Vec<_>>();
        let messages = vec![Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: images,
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let media_count = value["messages"][0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|block| block.get("type").and_then(|value| value.as_str()) == Some("image"))
            .count();

        assert_eq!(media_count, API_MAX_MEDIA_PER_REQUEST);
    }

    #[test]
    fn sdk_params_include_structured_output_format_like_official() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "return JSON".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.output_format = Some(serde_json::json!({
            "type": "json_schema",
            "schema": {
                "type": "object",
                "properties": {
                    "answer": { "type": "string" }
                },
                "required": ["answer"]
            }
        }));

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");

        assert_eq!(
            value["output_config"]["format"]["type"],
            serde_json::json!("json_schema")
        );
        assert_eq!(
            value["output_config"]["format"]["schema"]["properties"]["answer"]["type"],
            serde_json::json!("string")
        );
    }

    #[test]
    fn sdk_request_options_attach_beta_header_extra_body_output_config_and_context_management_like_official()
     {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::betas::clear_betas_caches();
        crate::services::analytics::growthbook::reset_growth_book();
        // CC `betas.ts:270-277`: SDK / print-mode sessions keep thinking
        // summaries (no redact-thinking beta), which is what lets
        // `clear_thinking_20251015` lead the context_management edits below.
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        crate::utils::process_env::set("CLAUDE_CODE_EXTRA_BODY", r#"{"service_tier":"priority"}"#);

        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "return JSON".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-6".to_string(),
            "repl_main_thread".to_string(),
        );
        options.effort_value = Some(EffortValue::Named("high".to_string()));
        options.output_format = Some(serde_json::json!({
            "type": "json_schema",
            "schema": { "type": "object" }
        }));
        options.task_budget = Some(TaskBudget {
            total: 100_000,
            remaining: Some(80_000),
        });

        let request_options = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Enabled {
                budget_tokens: Some(1024),
            },
            &options,
            &sdk_request_beta_capture_for_testing(&[], &options),
            None,
            anthropic_sdk::RequestOptions {
                max_retries: Some(0),
                ..Default::default()
            },
        )
        .expect("request options build");

        let beta_header = request_options
            .headers
            .as_ref()
            .and_then(|headers| headers.get("anthropic-beta"))
            .and_then(|value| value.as_deref())
            .expect("anthropic-beta header");
        assert!(beta_header.contains(crate::utils::betas::CLAUDE_CODE_20250219_BETA_HEADER));
        assert!(beta_header.contains(CONTEXT_MANAGEMENT_BETA_HEADER));
        assert!(beta_header.contains(EFFORT_BETA_HEADER));
        assert!(beta_header.contains(STRUCTURED_OUTPUTS_BETA_HEADER));
        assert!(beta_header.contains(TASK_BUDGETS_BETA_HEADER));
        assert_eq!(request_options.max_retries, Some(0));
        assert!(request_options.query.is_none());

        let patch_value = |path: &str| {
            request_options
                .json_body_patches
                .iter()
                .find_map(|patch| match patch {
                    anthropic_sdk::JsonBodyPatch::Set {
                        path: patch_path,
                        value,
                    } if patch_path == path => Some(value),
                    _ => None,
                })
        };

        assert_eq!(
            patch_value("service_tier"),
            Some(&serde_json::json!("priority"))
        );
        let output_config = patch_value("output_config")
            .and_then(|value| value.as_object())
            .expect("output_config patch");
        assert_eq!(output_config["effort"], serde_json::json!("high"));
        assert_eq!(
            output_config["format"]["type"],
            serde_json::json!("json_schema")
        );
        assert_eq!(
            output_config["task_budget"]["type"],
            serde_json::json!("tokens")
        );
        assert_eq!(
            patch_value("context_management").unwrap()["edits"][0]["type"],
            serde_json::json!("clear_thinking_20251015")
        );

        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
        crate::utils::betas::clear_betas_caches();
    }

    /// CC's params object (`claude.ts:1700-1727`) has `messages`, `system`
    /// and `context_management` before `...extraBodyParams`, and
    /// `output_config` after it: a `CLAUDE_CODE_EXTRA_BODY` key overwrites
    /// the first three, and `output_config`, built on the extra one,
    /// overwrites it.
    #[test]
    fn the_extra_body_overwrites_what_cc_spreads_before_it() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::betas::clear_betas_caches();
        crate::services::analytics::growthbook::reset_growth_book();
        // As in the test above: thinking summaries kept, so
        // `context_management` is sent.
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        crate::utils::process_env::set(
            "CLAUDE_CODE_EXTRA_BODY",
            r#"{"messages":"extra","system":"extra","context_management":"extra","output_config":{"other":true}}"#,
        );

        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hi".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-sonnet-4-6".to_string(),
            "repl_main_thread".to_string(),
        );
        options.effort_value = Some(EffortValue::Named("high".to_string()));

        let mut request_options = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Enabled {
                budget_tokens: Some(1024),
            },
            &options,
            &sdk_request_beta_capture_for_testing(&[], &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options build");
        apply_sdk_private_body_overrides(
            &mut request_options,
            &SdkPrivateBodyOverrides {
                messages: Some(serde_json::json!("planned")),
                system: Some(serde_json::json!("planned")),
            },
        );
        let mut body = serde_json::json!({});
        request_options.apply_json_body_patches(&mut body).unwrap();

        // An extra `output_config` that is not an object stays among the
        // extra params; CC's own, with the effort, still comes after it.
        crate::utils::process_env::set("CLAUDE_CODE_EXTRA_BODY", r#"{"output_config":null}"#);
        let null_extra = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Enabled {
                budget_tokens: Some(1024),
            },
            &options,
            &sdk_request_beta_capture_for_testing(&[], &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options build");
        let mut null_extra_body = serde_json::json!({});
        null_extra
            .apply_json_body_patches(&mut null_extra_body)
            .unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
        crate::utils::betas::clear_betas_caches();
        assert_eq!(
            null_extra_body["output_config"],
            serde_json::json!({"effort": "high"})
        );

        assert_eq!(body["messages"], "extra");
        assert_eq!(body["system"], "extra");
        assert_eq!(body["context_management"], "extra");
        // CC's `output_config` starts from the extra one (`claude.ts:1559-1561`)
        // and adds the effort, so it holds both.
        assert_eq!(
            body["output_config"],
            serde_json::json!({"other": true, "effort": "high"})
        );
    }

    #[test]
    fn explicit_output_format_body_header_order_and_empty_base_edge_matches_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let env_keys = [
            "NODE_ENV",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
            "DISABLE_INTERLEAVED_THINKING",
            "DISABLE_TELEMETRY",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "ANTHROPIC_BETAS",
            "CLAUDE_CODE_EXTRA_BODY",
        ];
        for key in env_keys {
            crate::utils::process_env::remove(key);
        }
        crate::services::analytics::growthbook::reset_growth_book();
        crate::utils::betas::clear_betas_caches();
        let mut gate_off = crate::utils::config::GlobalConfig::default();
        gate_off.cached_growth_book_features = Some(std::collections::HashMap::from([(
            "tengu_tool_pear".to_string(),
            serde_json::json!(false),
        )]));
        crate::utils::config::set_test_global_config(Some(gate_off));

        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "return JSON".to_string().into(),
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
        })];
        let explicit_format = serde_json::json!({
            "type": "json_schema",
            "schema": {"type":"object","properties":{"answer":{"type":"string"}}}
        });
        let mut options = Options::new("claude-sonnet-4-6".to_string(), "compact".to_string());
        options.output_format = Some(explicit_format.clone());

        let explicit =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert_eq!(explicit.output_config["format"], explicit_format);
        assert!(explicit.emit_betas);
        assert_eq!(
            explicit
                .betas
                .iter()
                .filter(|beta| beta.as_str() == STRUCTURED_OUTPUTS_BETA_HEADER)
                .count(),
            1
        );

        crate::utils::process_env::set(
            "CLAUDE_CODE_EXTRA_BODY",
            r#"{"output_config":{"other":true}}"#,
        );
        let merged_output_config =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert_eq!(
            merged_output_config.output_config["format"],
            explicit_format
        );
        assert_eq!(
            merged_output_config.output_config["other"],
            serde_json::json!(true)
        );
        assert_eq!(
            merged_output_config
                .betas
                .iter()
                .filter(|beta| beta.as_str() == STRUCTURED_OUTPUTS_BETA_HEADER)
                .count(),
            1
        );

        crate::utils::process_env::set(
            "CLAUDE_CODE_EXTRA_BODY",
            r#"{"output_config":{"format":{"type":"json_schema","schema":{"const":"extra"}},"other":true}}"#,
        );
        let extra_wins =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert_eq!(
            extra_wins.output_config["format"]["schema"]["const"],
            serde_json::json!("extra")
        );
        assert_eq!(extra_wins.output_config["other"], serde_json::json!(true));
        assert!(
            !extra_wins
                .betas
                .iter()
                .any(|beta| beta == STRUCTURED_OUTPUTS_BETA_HEADER)
        );
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");

        crate::utils::process_env::set("CLAUDE_CODE_USE_VERTEX", "1");
        crate::utils::betas::clear_betas_caches();
        let unsupported_provider =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert_eq!(
            unsupported_provider.output_config["format"],
            explicit_format
        );
        assert!(
            !unsupported_provider
                .betas
                .iter()
                .any(|beta| beta == STRUCTURED_OUTPUTS_BETA_HEADER)
        );
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");

        crate::utils::process_env::set("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1");
        crate::utils::betas::clear_betas_caches();
        let kill_bypass =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert!(
            kill_bypass
                .betas
                .iter()
                .any(|beta| beta == STRUCTURED_OUTPUTS_BETA_HEADER)
        );

        crate::utils::process_env::set("DISABLE_INTERLEAVED_THINKING", "1");
        crate::utils::betas::clear_betas_caches();
        options.model = "claude-haiku-4-5".to_string();
        let empty_base =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        assert!(!empty_base.emit_betas);
        assert_eq!(empty_base.output_config["format"], explicit_format);
        assert!(
            empty_base
                .betas
                .iter()
                .any(|beta| beta == STRUCTURED_OUTPUTS_BETA_HEADER)
        );
        let request = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Disabled,
            &options,
            &sdk_request_beta_capture_for_testing(&[], &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .unwrap();
        assert!(
            request
                .headers
                .as_ref()
                .and_then(|headers| headers.get("anthropic-beta"))
                .is_none()
        );
        assert!(request.json_body_patches.iter().any(|patch| matches!(
            patch,
            anthropic_sdk::JsonBodyPatch::Set { path, value }
                if path == "output_config" && value["format"] == explicit_format
        )));

        for key in env_keys {
            crate::utils::process_env::remove(key);
        }
        crate::utils::config::set_test_global_config(None);
        crate::utils::betas::clear_betas_caches();
    }

    #[test]
    fn rollout_header_tool_independence_and_custom_duplicates_matches_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in [
            "NODE_ENV",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
            "DISABLE_TELEMETRY",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "ANTHROPIC_BETAS",
        ] {
            crate::utils::process_env::remove(key);
        }
        crate::services::analytics::growthbook::reset_growth_book();
        crate::utils::betas::clear_betas_caches();
        let mut gate_on = crate::utils::config::GlobalConfig::default();
        gate_on.cached_growth_book_features = Some(std::collections::HashMap::from([(
            "tengu_tool_pear".to_string(),
            serde_json::json!(true),
        )]));
        crate::utils::config::set_test_global_config(Some(gate_on));

        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hello".to_string().into(),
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
        })];
        let options = Options::new("claude-sonnet-4-6".to_string(), "compact".to_string());
        let no_tools =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &[], &options)
                .unwrap();
        // The injected `tengu_tool_pear` cache is inert: the gate resolves from
        // the source-controlled switch table, so nothing but an explicit
        // output_format or ANTHROPIC_BETAS adds the header.
        assert!(!crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::StrictToolSchemas,
        ));
        assert!(
            !no_tools
                .betas
                .iter()
                .any(|beta| beta == STRUCTURED_OUTPUTS_BETA_HEADER)
        );
        let non_strict_tool = Tool {
            name: "NonStrict".to_string(),
            description: "non-strict".to_string(),
            input_schema: serde_json::json!({"type":"object","properties":{}}),
            ..Default::default()
        };
        let only_non_strict = build_sdk_request_options_plan(
            &messages,
            &ThinkingConfig::Disabled,
            &[non_strict_tool],
            &options,
        )
        .unwrap();
        // Tool independence still holds: the declared tools never move the
        // header either way.
        assert_eq!(only_non_strict.betas, no_tools.betas);
        let mut rollout_with_explicit = options.clone();
        rollout_with_explicit.output_format = Some(serde_json::json!({
            "type":"json_schema",
            "schema":{"type":"object"}
        }));
        let one_rollout_copy = build_sdk_request_options_plan(
            &messages,
            &ThinkingConfig::Disabled,
            &[],
            &rollout_with_explicit,
        )
        .unwrap();
        assert_eq!(
            one_rollout_copy
                .betas
                .iter()
                .filter(|beta| beta.as_str() == STRUCTURED_OUTPUTS_BETA_HEADER)
                .count(),
            1
        );

        crate::utils::betas::clear_betas_caches();
        let mut gate_off = crate::utils::config::GlobalConfig::default();
        gate_off.cached_growth_book_features = Some(std::collections::HashMap::from([(
            "tengu_tool_pear".to_string(),
            serde_json::json!(false),
        )]));
        crate::utils::config::set_test_global_config(Some(gate_off));
        let mut explicit_options = options.clone();
        explicit_options.output_format = Some(serde_json::json!({
            "type":"json_schema",
            "schema":{"type":"object"}
        }));
        let retry_capture = sdk_request_beta_capture_for_testing(&[], &explicit_options);
        let mut retry_options = explicit_options.clone();
        retry_options.model = "unsupported-retry-model".to_string();
        let retry_first = params_from_context(
            &messages,
            &ThinkingConfig::Disabled,
            &retry_options,
            &retry_capture,
        )
        .unwrap();
        let retry_second = params_from_context(
            &messages,
            &ThinkingConfig::Disabled,
            &retry_options,
            &retry_capture,
        )
        .unwrap();
        assert_eq!(retry_first.betas, retry_second.betas);
        assert_eq!(
            retry_first
                .betas
                .iter()
                .filter(|beta| beta.as_str() == STRUCTURED_OUTPUTS_BETA_HEADER)
                .count(),
            1
        );

        crate::utils::process_env::set(
            "ANTHROPIC_BETAS",
            format!("{0},{0}", STRUCTURED_OUTPUTS_BETA_HEADER),
        );
        crate::utils::betas::clear_betas_caches();
        let first = build_sdk_request_options_plan(
            &messages,
            &ThinkingConfig::Disabled,
            &[],
            &explicit_options,
        )
        .unwrap();
        let second = build_sdk_request_options_plan(
            &messages,
            &ThinkingConfig::Disabled,
            &[],
            &explicit_options,
        )
        .unwrap();
        assert_eq!(first.betas, second.betas);
        assert_eq!(first.output_config, second.output_config);
        assert_eq!(
            first
                .betas
                .iter()
                .filter(|beta| beta.as_str() == STRUCTURED_OUTPUTS_BETA_HEADER)
                .count(),
            2
        );
        let request = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Disabled,
            &explicit_options,
            &sdk_request_beta_capture_for_testing(&[], &explicit_options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .unwrap();
        let emitted = request
            .headers
            .as_ref()
            .and_then(|headers| headers.get("anthropic-beta"))
            .and_then(|value| value.as_deref())
            .unwrap()
            .split(',')
            .map(str::to_string)
            .collect::<Vec<_>>();
        assert_eq!(emitted, first.betas);

        crate::utils::process_env::remove("ANTHROPIC_BETAS");
        crate::utils::config::set_test_global_config(None);
        crate::utils::betas::clear_betas_caches();
    }

    #[test]
    fn source_local_beta_guards_preserve_intentional_duplicates_matches_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in [
            "NODE_ENV",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
            "ENABLE_TOOL_SEARCH",
            "ANTHROPIC_BETAS",
            "CLAUDE_CODE_EXTRA_BODY",
        ] {
            crate::utils::process_env::remove(key);
        }
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        crate::utils::betas::clear_betas_caches();

        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "test beta ordering".to_string().into(),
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
        })];
        crate::utils::process_env::set("ANTHROPIC_BETAS", ADVISOR_BETA_HEADER);
        let mut advisor_options =
            Options::new("claude-sonnet-4-6".to_string(), "compact".to_string());
        advisor_options.advisor_model = Some("claude-haiku-4-5".to_string());
        let advisor_capture = sdk_request_beta_capture_for_testing(&[], &advisor_options);
        assert_eq!(
            advisor_capture
                .betas
                .iter()
                .filter(|beta| beta.as_str() == ADVISOR_BETA_HEADER)
                .count(),
            2
        );

        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        crate::utils::process_env::set("ANTHROPIC_BETAS", TOOL_SEARCH_BETA_HEADER_3P);
        crate::utils::betas::clear_betas_caches();
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];
        let plan =
            build_sdk_request_options_plan(&messages, &ThinkingConfig::Disabled, &tools, &options)
                .unwrap();
        assert_eq!(
            plan.extra_body_params["anthropic_beta"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|beta| beta.as_str() == Some(TOOL_SEARCH_BETA_HEADER_3P))
                .count(),
            2
        );

        for key in [
            "CLAUDE_CODE_USE_BEDROCK",
            "ANTHROPIC_BETAS",
            "ENABLE_TOOL_SEARCH",
        ] {
            crate::utils::process_env::remove(key);
        }
        crate::utils::config::set_test_global_config(None);
        crate::utils::betas::clear_betas_caches();
    }

    #[test]
    fn sdk_request_options_add_tool_search_beta_when_deferred_loading_is_sent() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "search tools".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-6".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        let request_options = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Disabled,
            &options,
            &sdk_request_beta_capture_for_testing(&tools, &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options build");
        let beta_header = request_options
            .headers
            .as_ref()
            .and_then(|headers| headers.get("anthropic-beta"))
            .and_then(|value| value.as_deref())
            .expect("anthropic-beta header");

        assert!(beta_header.contains(crate::utils::betas::TOOL_SEARCH_BETA_HEADER_1P));
    }

    #[test]
    fn sdk_params_keep_tool_search_available_while_mcp_servers_pending_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "search tools".to_string().into(),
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
        })];
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::bash_tool::bash_tool_schema(),
        ];
        let mut pending_options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        pending_options.has_pending_mcp_servers = Some(true);

        let pending_params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &pending_options,
        )
        .expect("SDK params build");
        let pending_value = serde_json::to_value(pending_params).expect("params serialize");
        let pending_tool_names = pending_value
            .get("tools")
            .and_then(|value| value.as_array())
            .expect("tools are serialized")
            .iter()
            .filter_map(|tool| tool.get("name").and_then(|value| value.as_str()))
            .collect::<Vec<_>>();
        assert!(pending_tool_names.contains(&"ToolSearch"));
        assert!(pending_tool_names.contains(&"Bash"));

        let request_options = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Disabled,
            &pending_options,
            &sdk_request_beta_capture_for_testing(&tools, &pending_options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options build");
        let beta_header = request_options
            .headers
            .as_ref()
            .and_then(|headers| headers.get("anthropic-beta"))
            .and_then(|value| value.as_deref())
            .expect("anthropic-beta header");
        assert!(beta_header.contains(crate::utils::betas::TOOL_SEARCH_BETA_HEADER_1P));

        let mut settled_options = pending_options.clone();
        settled_options.has_pending_mcp_servers = Some(false);
        let settled_params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &settled_options,
        )
        .expect("SDK params build");
        let settled_value = serde_json::to_value(settled_params).expect("params serialize");
        let settled_tool_names = settled_value
            .get("tools")
            .and_then(|value| value.as_array())
            .expect("tools are serialized")
            .iter()
            .filter_map(|tool| tool.get("name").and_then(|value| value.as_str()))
            .collect::<Vec<_>>();
        assert!(!settled_tool_names.contains(&"ToolSearch"));
        assert!(settled_tool_names.contains(&"Bash"));
    }

    #[test]
    fn sdk_request_options_put_bedrock_only_betas_in_extra_body_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        crate::utils::process_env::remove("DISABLE_INTERLEAVED_THINKING");
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
        crate::utils::betas::clear_betas_caches();
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "search tools".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514[1m]".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        let request_options = build_sdk_message_request_options(
            &messages,
            &ThinkingConfig::Disabled,
            &options,
            &sdk_request_beta_capture_for_testing(&tools, &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options build");
        let beta_header = request_options
            .headers
            .as_ref()
            .and_then(|headers| headers.get("anthropic-beta"))
            .and_then(|value| value.as_deref())
            .unwrap_or_default();
        assert!(!beta_header.contains(crate::utils::betas::TOOL_SEARCH_BETA_HEADER_3P));
        assert!(!beta_header.contains(crate::utils::betas::CONTEXT_1M_BETA_HEADER));
        assert!(!beta_header.contains(crate::utils::betas::INTERLEAVED_THINKING_BETA_HEADER));

        let anthropic_beta = request_options
            .json_body_patches
            .iter()
            .find_map(|patch| match patch {
                anthropic_sdk::JsonBodyPatch::Set { path, value } if path == "anthropic_beta" => {
                    value.as_array()
                }
                _ => None,
            })
            .expect("anthropic_beta extra body patch");
        let beta_strings = anthropic_beta
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<Vec<_>>();
        assert!(beta_strings.contains(&crate::utils::betas::TOOL_SEARCH_BETA_HEADER_3P));
        assert!(beta_strings.contains(&crate::utils::betas::CONTEXT_1M_BETA_HEADER));
        assert!(beta_strings.contains(&crate::utils::betas::INTERLEAVED_THINKING_BETA_HEADER));

        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::betas::clear_betas_caches();
    }

    #[test]
    fn query_single_shot_helpers_match_official_prompt_and_options_shape() {
        let mut options = Options::new(
            "claude-opus-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.enable_prompt_caching = None;
        let output_format = serde_json::json!({
            "type": "json_schema",
            "schema": { "type": "object" }
        });

        let messages = single_user_prompt_messages("summarize this");
        let single_shot_options = single_shot_query_options(
            &options,
            Some("claude-sonnet-4-20250514".to_string()),
            Some(&output_format),
        );

        assert_eq!(single_shot_options.model, "claude-sonnet-4-20250514");
        assert_eq!(single_shot_options.enable_prompt_caching, Some(false));
        assert_eq!(single_shot_options.output_format, Some(output_format));
        assert_eq!(messages.len(), 1);
        match &messages[0] {
            Message::User(user) => assert_eq!(
                user.content,
                vec![crate::types::message::UserContent::Text(
                    "summarize this".to_string().into()
                )]
            ),
            other => panic!("expected user message, got {other:?}"),
        }
    }

    #[test]
    fn get_all_base_tools_are_passed_to_sdk_params() {
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "use a tool".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = crate::tools::get_all_base_tools();

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let api_tools = value
            .get("tools")
            .and_then(|value| value.as_array())
            .expect("tools are serialized");

        assert!(!api_tools.is_empty());
        assert!(
            api_tools
                .iter()
                .any(|tool| tool.get("name").and_then(|value| value.as_str()) == Some("Bash"))
        );
        assert!(api_tools.iter().any(|tool| {
            tool.get("input_schema")
                .and_then(|schema| schema.get("properties"))
                .and_then(|properties| properties.get("command"))
                .is_some()
        }));
    }

    #[test]
    fn sdk_params_mark_deferred_tools_for_tool_search_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        let messages = vec![
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::Text(
                    "use a deferred tool".to_string().into(),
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
            }),
            Message::User(UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::ToolResult(
                    crate::types::message::ToolResult {
                        tool_use_id: crate::types::ids::ToolUseId("toolu_search".to_string()),
                        content: "{}".to_string(),
                        is_error: false,
                        content_blocks: vec![
                            crate::types::message::ToolResultContentBlock::ToolReference {
                                tool_name: "WebFetch".to_string(),
                            },
                        ],
                        tool_use_result: None,
                    },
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
            }),
        ];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let web_fetch = value
            .get("tools")
            .and_then(|value| value.as_array())
            .and_then(|tools| {
                tools.iter().find(|tool| {
                    tool.get("name").and_then(|value| value.as_str()) == Some("WebFetch")
                })
            })
            .expect("WebFetch tool should serialize");
        let tool_search = value
            .get("tools")
            .and_then(|value| value.as_array())
            .and_then(|tools| {
                tools.iter().find(|tool| {
                    tool.get("name").and_then(|value| value.as_str()) == Some("ToolSearch")
                })
            })
            .expect("ToolSearch tool should serialize");

        assert_eq!(web_fetch["defer_loading"], serde_json::json!(true));
        assert!(tool_search.get("defer_loading").is_none());
    }

    #[test]
    fn sdk_params_with_tool_search_omit_undiscovered_deferred_tools_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "search for tools".to_string().into(),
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
        })];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let api_tools = value
            .get("tools")
            .and_then(|value| value.as_array())
            .expect("tools are serialized");

        assert!(api_tools.iter().any(|tool| {
            tool.get("name").and_then(|value| value.as_str()) == Some("ToolSearch")
        }));
        assert!(
            !api_tools.iter().any(|tool| {
                tool.get("name").and_then(|value| value.as_str()) == Some("WebFetch")
            })
        );
    }

    crate::utils::test_env::audience_tests!(
        #[test]
        fn sdk_params_announce_deferred_tools_ahead_of_the_conversation_like_official
    );

    /// CC `claude.ts:1327-1344`: with tool search on and no
    /// `deferred_tools_delta` attachments, the request opens with a meta user
    /// message of its own naming every deferred tool, sorted — discovered or
    /// not, built-in or MCP. Internal builds announce them through the
    /// attachments instead (`isDeferredToolsDeltaEnabled`); a model without
    /// tool search gets no list; and with MCP servers still connecting but
    /// nothing deferred yet, ToolSearch stays in the request with no list.
    fn sdk_params_announce_deferred_tools_ahead_of_the_conversation_like_official(
        audience: crate::utils::build_profile::BuildAudience,
    ) {
        let _audience = crate::utils::test_env::AudienceOverrideGuard::set(audience);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _betas = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let _mode = EnvVarGuard::unset("ENABLE_TOOL_SEARCH");
        let mut search = crate::utils::messages::create_assistant_message(String::new());
        search.content = vec![crate::types::message::AssistantContent::ToolUse(
            crate::types::message::ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_search".to_string()),
                name: "ToolSearch".to_string(),
                input: serde_json::json!({"query": "select:WebFetch", "max_results": 5}),
            },
        )];
        let mut found = crate::utils::messages::create_user_message(String::new());
        found.content = vec![crate::types::message::UserContent::ToolResult(
            crate::types::message::ToolResult {
                tool_use_id: crate::types::ids::ToolUseId("toolu_search".to_string()),
                content: "{}".to_string(),
                is_error: false,
                content_blocks: vec![
                    crate::types::message::ToolResultContentBlock::ToolReference {
                        tool_name: "WebFetch".to_string(),
                    },
                ],
                tool_use_result: None,
            },
        )];
        let messages = vec![
            Message::User(crate::utils::messages::create_user_message(
                "use a deferred tool".to_string(),
            )),
            Message::Assistant(search),
            Message::User(found),
        ];
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_search_tool::web_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
            wire_test_mcp_tool("srv", "ping"),
        ];
        let request = |model: &str, tools: &[Tool], pending_mcp_servers: bool| {
            let mut options = Options::new(model.to_string(), "repl_main_thread".to_string());
            options.has_pending_mcp_servers = Some(pending_mcp_servers);
            let params = build_sdk_message_create_params(
                &messages,
                &Vec::new(),
                &ThinkingConfig::Disabled,
                tools,
                &options,
            )
            .expect("SDK params build");
            serde_json::to_value(params).expect("params serialize")
        };
        let lists = |value: &serde_json::Value| {
            value["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .filter(|message| message.to_string().contains("available-deferred-tools"))
                .count()
        };

        let value = request("claude-sonnet-4-20250514", &tools, false);
        if crate::utils::tool_search::is_deferred_tools_delta_enabled() {
            assert_eq!(lists(&value), 0, "messages={}", value["messages"]);
        } else {
            assert_eq!(
                value["messages"][0],
                serde_json::json!({
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": "<available-deferred-tools>\nWebFetch\nWebSearch\nmcp__srv__ping\n</available-deferred-tools>",
                    }],
                }),
                "messages={}",
                value["messages"]
            );
            assert_eq!(
                value["messages"][1]["content"][0],
                serde_json::json!({"type": "text", "text": "use a deferred tool"}),
                "messages={}",
                value["messages"]
            );
            assert_eq!(lists(&value), 1);
        }

        assert_eq!(lists(&request("claude-3-5-haiku-latest", &tools, false)), 0);

        let only_search = [crate::tools::tool_search_tool::tool_search_tool_schema()];
        let pending = request("claude-sonnet-4-20250514", &only_search, true);
        assert!(
            pending["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .any(|tool| tool["name"] == "ToolSearch"),
            "tools={}",
            pending["tools"]
        );
        assert_eq!(lists(&pending), 0, "messages={}", pending["messages"]);
    }

    #[test]
    fn sdk_params_do_not_mark_deferred_tools_when_tool_search_request_gate_is_off() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        crate::utils::process_env::remove("ENABLE_TOOL_SEARCH");
        let messages = vec![Message::User(UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "use a deferred tool".to_string().into(),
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
        })];
        let mut options = Options::new(
            "claude-3-5-haiku-latest".to_string(),
            "repl_main_thread".to_string(),
        );
        let tools = vec![
            crate::tools::tool_search_tool::tool_search_tool_schema(),
            crate::tools::web_fetch_tool::web_fetch_tool_schema(),
        ];

        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let web_fetch = value
            .get("tools")
            .and_then(|value| value.as_array())
            .and_then(|tools| {
                tools.iter().find(|tool| {
                    tool.get("name").and_then(|value| value.as_str()) == Some("WebFetch")
                })
            })
            .expect("WebFetch tool should serialize");
        assert!(web_fetch.get("defer_loading").is_none());

        options.model = "claude-sonnet-4-20250514".to_string();
        let no_tool_search_tools = vec![crate::tools::web_fetch_tool::web_fetch_tool_schema()];
        let params = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &no_tool_search_tools,
            &options,
        )
        .expect("SDK params build");
        let value = serde_json::to_value(params).expect("params serialize");
        let web_fetch = value
            .get("tools")
            .and_then(|value| value.as_array())
            .and_then(|tools| tools.first())
            .expect("WebFetch tool should serialize");
        assert!(web_fetch.get("defer_loading").is_none());
    }

    #[test]
    fn get_all_base_tools_include_common_official_base_tools() {
        let names = crate::tools::get_all_base_tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect::<std::collections::BTreeSet<_>>();

        for expected in [
            "Agent",
            "Bash",
            "Read",
            "Edit",
            "Write",
            "Glob",
            "Grep",
            "ExitPlanMode",
            "NotebookEdit",
            "WebFetch",
            "WebSearch",
            "TaskStop",
            "AskUserQuestion",
            "Skill",
            "ListMcpResourcesTool",
            "ReadMcpResourceTool",
            "EnterPlanMode",
            "TodoWrite",
        ] {
            assert!(names.contains(expected), "missing {expected} tool schema");
        }
        assert!(
            names.contains("TaskOutput"),
            "getAllBaseTools always includes TaskOutput before isEnabled filtering",
        );
        let active_names = crate::tools::get_tools(&crate::tool::ToolPermissionContext::default())
            .into_iter()
            .map(|tool| tool.name)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            active_names.contains("TaskOutput"),
            crate::utils::build_profile::build_audience().is_external(),
            "getTools applies TaskOutput's external-distribution isEnabled gate",
        );
    }

    #[test]
    fn max_output_tokens_projects_official_system_api_error_message() {
        let error = max_output_tokens_system_api_error_message(64_000);

        assert!(
            error
                .content
                .contains("Claude's response exceeded the 64000 output token maximum")
        );
        assert_eq!(error.api_error, "max_output_tokens");
        assert_eq!(error.error, "max_output_tokens");
        assert_eq!(error.error_details, None);
    }

    #[test]
    fn refusal_stop_reason_projects_official_system_api_error_message() {
        let error = refusal_system_api_error_message("claude-opus-4-20250514")
            .expect("refusal should produce API error message");

        assert!(error.content.contains("Claude Code is unable to respond"));
        assert_eq!(error.error, "invalid_request");
        assert_eq!(error.api_error, "");
        assert!(error.content.contains("/model claude-sonnet-4-20250514"));
    }

    fn cannot_retry(
        original_error: crate::services::api::with_retry::RetryableError,
        model: &str,
    ) -> anyhow::Error {
        anyhow::Error::new(crate::services::api::with_retry::CannotRetryError {
            original_error,
            retry_context: crate::services::api::with_retry::RetryContext {
                max_tokens_override: None,
                model: model.to_string(),
                thinking_config: crate::utils::thinking::ThinkingConfig::Disabled,
                fast_mode: None,
            },
        })
    }

    /// CC `claude.ts:2756-2760`: the message is built from the
    /// `originalError` and the model the last attempt used, not
    /// `options.model`.
    #[test]
    fn a_cannot_retry_error_is_described_with_its_retry_model_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        let error = cannot_retry(
            crate::services::api::with_retry::RetryableError::Api(
                crate::services::api::with_retry::ApiError {
                    status: Some(404),
                    message: "404 model not found".to_string(),
                    headers: Default::default(),
                    body: None,
                },
            ),
            "claude-retry-model",
        );

        let message = system_api_error_message_from_error(&error, "claude-options-model");

        assert!(
            message
                .content
                .starts_with("There's an issue with the selected model (claude-retry-model)."),
            "{}",
            message.content
        );
        assert_eq!(message.error, "invalid_request");
        assert_eq!(message.api_error, "");
        assert_eq!(message.error_details, None);
    }

    /// CC tests `instanceof APIConnectionTimeoutError` first; the SDK's
    /// timeout text (`Request timed out.`) has no `timeout` in it, so only
    /// the class keeps it off the connection branch.
    #[test]
    fn a_timeout_that_ran_out_of_retries_reads_as_a_timeout_like_official() {
        let error = cannot_retry(
            sdk_api_error_to_retryable(anthropic_sdk::ApiError::ConnectionTimeout {
                message: "Request timed out.".to_string(),
            }),
            "claude-sonnet-4-20250514",
        );

        let message = system_api_error_message_from_error(&error, "claude-sonnet-4-20250514");

        assert_eq!(
            message.content,
            crate::services::api::errors::API_TIMEOUT_ERROR_MESSAGE
        );
        assert_eq!(message.error, "unknown");
    }

    /// Secrets are redacted from the raw error text only: CC's own copy
    /// names `ANTHROPIC_API_KEY` and must reach the user unchanged.
    #[test]
    fn redaction_touches_the_raw_error_and_leaves_the_official_copy_alone() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Not the recipes' mock subscriber, and no managed OAuth context: the
        // env key is what is on the wire.
        let _isolated = crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({}));
        let _remote = EnvVarGuard::unset("CLAUDE_CODE_REMOTE");
        let _entrypoint = EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT");
        let _ci = EnvVarGuard::set("CI", "1");
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test-secret");
        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "oauth-test-token");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");

        // Newlines survive: the text becomes CC's message and `errorDetails`.
        let leaked = anyhow::anyhow!("upstream echoed\nsk-ant-test-secret");
        let message = system_api_error_message_from_error(&leaked, "claude-sonnet-4-20250514");
        assert_eq!(message.content, "API Error: upstream echoed\n<redacted>");

        let disabled = cannot_retry(
            crate::services::api::with_retry::RetryableError::Api(
                crate::services::api::with_retry::ApiError {
                    status: Some(400),
                    message: "400 This organization has been disabled.".to_string(),
                    headers: Default::default(),
                    body: None,
                },
            ),
            "claude-sonnet-4-20250514",
        );
        let message = system_api_error_message_from_error(&disabled, "claude-sonnet-4-20250514");
        assert_eq!(
            message.content,
            crate::services::api::errors::ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH
        );
        assert_eq!(message.error, "invalid_request");
    }

    #[test]
    fn get_tools_filter_blanket_deny_rules_before_sdk_params() {
        let mut context = crate::tool::ToolPermissionContext::default();
        context.always_deny_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash", None,
            )],
        );

        let tools = crate::tools::get_tools(&context);

        assert!(tools.iter().all(|tool| tool.name != "Bash"));
        assert!(tools.iter().any(|tool| tool.name == "Read"));
    }

    #[test]
    fn streaming_usage_and_stop_reason_helpers_preserve_sdk_metadata() {
        use anthropic_sdk::resources::beta::messages::BetaStopReason;
        let usage: anthropic_sdk::resources::beta::messages::BetaUsage =
            serde_json::from_value(serde_json::json!({
                "cache_creation_input_tokens": 12,
                "cache_read_input_tokens": 34,
                "input_tokens": 100,
                "output_tokens": 0
            }))
            .unwrap();
        let initial = sdk_usage_to_token_usage(&usage);
        assert_eq!(initial.input_tokens, 100);
        assert_eq!(initial.cache_creation_input_tokens, 12);
        assert_eq!(initial.cache_read_input_tokens, 34);
        assert_eq!(initial.cache_deleted_input_tokens, 0);

        let delta: anthropic_sdk::resources::beta::messages::BetaMessageDeltaUsage =
            serde_json::from_value(serde_json::json!({
                "cache_read_input_tokens": 55,
                "output_tokens": 77
            }))
            .unwrap();
        let merged = merge_sdk_delta_usage(Some(initial), &delta);
        assert_eq!(merged.input_tokens, 100);
        assert_eq!(merged.output_tokens, 77);
        assert_eq!(merged.cache_creation_input_tokens, 12);
        assert_eq!(merged.cache_read_input_tokens, 55);
        assert_eq!(merged.cache_deleted_input_tokens, 0);

        // `claude.ts:2932-2945`: a delta's `0` or `null` keeps the count.
        let zeroes: anthropic_sdk::resources::beta::messages::BetaMessageDeltaUsage =
            serde_json::from_value(serde_json::json!({
                "input_tokens": 0,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": null,
                "output_tokens": 80
            }))
            .unwrap();
        let kept = merge_sdk_delta_usage(Some(merged.clone()), &zeroes);
        assert_eq!(kept.input_tokens, 100);
        assert_eq!(kept.cache_creation_input_tokens, 12);
        assert_eq!(kept.cache_read_input_tokens, 55);
        assert_eq!(kept.output_tokens, 80);

        // `claude.ts:2970`, `:3024`: the field is read only under
        // `feature('CACHED_MICROCOMPACT')`, off in the production build.
        let usage_with_deletions = serde_json::json!({ "cache_deleted_input_tokens": 64 });
        assert_eq!(sdk_cache_deleted_input_tokens(&usage_with_deletions), None);
        let cached_microcompact = FeatureOverrideGuard::set(FeatureFlag::CachedMicrocompact, true);
        assert_eq!(
            sdk_cache_deleted_input_tokens(&usage_with_deletions),
            Some(64)
        );
        // The SDK's types keep the undeclared key, where CC's cast finds it.
        let usage: anthropic_sdk::resources::beta::messages::BetaUsage =
            serde_json::from_value(serde_json::json!({
                "input_tokens": 100, "output_tokens": 0, "cache_deleted_input_tokens": 64
            }))
            .unwrap();
        assert_eq!(
            sdk_usage_to_token_usage(&usage).cache_deleted_input_tokens,
            64
        );
        let delta: anthropic_sdk::resources::beta::messages::BetaMessageDeltaUsage =
            serde_json::from_value(serde_json::json!({
                "output_tokens": 77, "cache_deleted_input_tokens": 65
            }))
            .unwrap();
        assert_eq!(
            merge_sdk_delta_usage(Some(merged), &delta).cache_deleted_input_tokens,
            65
        );
        drop(cached_microcompact);

        // Every beta stop reason has its own value, the beta-only ones too.
        for (reason, expected) in [
            (
                BetaStopReason::ToolUse,
                crate::types::message::StopReason::ToolUse,
            ),
            (
                BetaStopReason::PauseTurn,
                crate::types::message::StopReason::PauseTurn,
            ),
            (
                BetaStopReason::Refusal,
                crate::types::message::StopReason::Refusal,
            ),
            (
                BetaStopReason::Compaction,
                crate::types::message::StopReason::Compaction,
            ),
            (
                BetaStopReason::ModelContextWindowExceeded,
                crate::types::message::StopReason::ModelContextWindowExceeded,
            ),
            // One the SDK's union does not list, kept as it came.
            (
                BetaStopReason::Other("brand_new_reason".to_string()),
                crate::types::message::StopReason::Other("brand_new_reason".to_string()),
            ),
        ] {
            let expected_json = serde_json::to_value(&reason).unwrap();
            let mapped = sdk_stop_reason_to_message_stop_reason(Some(reason)).unwrap();
            assert_eq!(mapped, expected);
            // The transcript writes the API's string back.
            assert_eq!(serde_json::to_value(&mapped).unwrap(), expected_json);
        }
    }

    fn sdk_block(block: JsonValue) -> anthropic_sdk::resources::beta::messages::BetaContentBlock {
        serde_json::from_value(block).unwrap()
    }

    fn sdk_delta(
        delta: JsonValue,
    ) -> anthropic_sdk::resources::beta::messages::BetaContentBlockDelta {
        serde_json::from_value(delta).unwrap()
    }

    /// CC never rebuilds an assistant text block (`claude.ts:2019-2028`,
    /// `utils/messages.ts:2241`): a whole block, a streamed one (`{...start,
    /// text: ''}` plus its deltas) and one the SDK's types did not read keep
    /// the keys they came with, and the next request sends them back.
    #[test]
    fn a_text_block_goes_back_with_the_keys_it_came_with_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        let content = |block: ActiveClaudeStreamBlock| {
            claude_stream_item_to_assistant_content(block.into_item().unwrap()).unwrap()
        };
        let as_block = |content: &crate::types::message::AssistantContent| match content {
            crate::types::message::AssistantContent::Text(text) => text.to_block(),
            other => panic!("{other:?}"),
        };
        let citation = serde_json::json!({
            "type": "web_search_result_location", "cited_text": "c",
            "encrypted_index": "e", "title": null, "url": "https://a.example"
        });
        let whole = serde_json::json!(
            {"type": "text", "text": "cited", "citations": [citation], "new_key": 1}
        );
        let whole_content = content(ActiveClaudeStreamBlock::from_content_block(sdk_block(
            whole.clone(),
        )));
        assert_eq!(as_block(&whole_content), whole);

        let mut streamed = ActiveClaudeStreamBlock::started(sdk_block(
            serde_json::json!({"type": "text", "text": "repeated", "citations": null}),
        ));
        streamed
            .push_delta(sdk_delta(
                serde_json::json!({"type": "text_delta", "text": "hi"}),
            ))
            .unwrap();
        // A citations delta changes nothing (CC's TODO, `claude.ts:2084-2086`).
        streamed
            .push_delta(sdk_delta(
                serde_json::json!({"type": "citations_delta", "citation": citation.clone()}),
            ))
            .unwrap();
        assert_eq!(
            as_block(&content(streamed)),
            serde_json::json!({"type": "text", "text": "hi", "citations": null})
        );

        // `citations` that are not an array: the SDK reads no text block.
        let mut unread = ActiveClaudeStreamBlock::started(sdk_block(
            serde_json::json!({"type": "text", "text": "", "citations": {}}),
        ));
        unread
            .push_delta(sdk_delta(
                serde_json::json!({"type": "text_delta", "text": "y"}),
            ))
            .unwrap();
        assert_eq!(
            as_block(&content(unread)),
            serde_json::json!({"type": "text", "text": "y", "citations": {}})
        );

        let messages = vec![
            Message::User(crate::utils::messages::create_user_message("q".to_string())),
            Message::Assistant(assistant_message_for_completed_block(
                whole_content,
                None,
                None,
                Some("msg_cited".to_string()),
                Some(crate::types::message::StopReason::EndTurn),
                None,
            )),
            Message::User(crate::utils::messages::create_user_message(
                "more".to_string(),
            )),
        ];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let body = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .unwrap();
        assert_eq!(body["messages"][1]["content"][0], whole);
    }

    /// CC builds a block by its `type` whatever its shape
    /// (`claude.ts:1995-2049`): a listed type the SDK's types did not read is
    /// still that block, takes its deltas and is yielded; any other type is
    /// CC's `default` arm, kept and yielded as it came.
    #[test]
    fn a_block_the_sdks_types_did_not_read_is_built_by_its_type() {
        use anthropic_sdk::resources::beta::messages::BetaContentBlock;

        // A thinking block whose thinking is null; one whose signature is
        // null, which the SDK reads now, is built the same way.
        let block =
            sdk_block(serde_json::json!({"type": "thinking", "thinking": null, "signature": ""}));
        assert!(matches!(block, BetaContentBlock::Unknown(_)), "{block:?}");
        for block in [
            block,
            sdk_block(serde_json::json!({"type": "thinking", "thinking": "", "signature": null})),
        ] {
            let mut started = ActiveClaudeStreamBlock::started(block);
            started
                .push_delta(sdk_delta(
                    serde_json::json!({"type": "thinking_delta", "thinking": "pondered"}),
                ))
                .unwrap();
            started
                .push_delta(sdk_delta(
                    serde_json::json!({"type": "signature_delta", "signature": "sig"}),
                ))
                .unwrap();
            assert!(matches!(
                started.into_item(),
                Some(ClaudeStreamItem::Thinking(block))
                    if block.thinking == "pondered" && block.signature() == "sig"
            ));
        }

        // A text block whose citations are not an array.
        let mut started = ActiveClaudeStreamBlock::started(sdk_block(
            serde_json::json!({"type": "text", "text": "", "citations": {}}),
        ));
        started
            .push_delta(sdk_delta(
                serde_json::json!({"type": "text_delta", "text": "hi"}),
            ))
            .unwrap();
        assert!(matches!(started.into_item(), Some(ClaudeStreamItem::Text(text)) if text == "hi"));

        // A tool use without its input.
        let mut started = ActiveClaudeStreamBlock::started(sdk_block(
            serde_json::json!({"type": "tool_use", "id": "toolu_1", "name": "Read"}),
        ));
        started
            .push_delta(sdk_delta(
                serde_json::json!({"type": "input_json_delta", "partial_json": "{\"file_path\":\"/a\"}"}),
            ))
            .unwrap();
        assert!(matches!(
            started.into_item(),
            Some(ClaudeStreamItem::ToolUse { id, name, input, is_server: false })
                if id == "toolu_1" && name == "Read" && input == serde_json::json!({"file_path": "/a"})
        ));

        // A redacted thinking block without its data is still one, so the
        // checks that pass over thinking pass over it.
        let block = sdk_block(serde_json::json!({"type": "redacted_thinking", "data": null}));
        assert!(matches!(block, BetaContentBlock::Unknown(_)), "{block:?}");
        assert_eq!(
            ActiveClaudeStreamBlock::started(block).into_item(),
            Some(ClaudeStreamItem::RedactedThinking(String::new()))
        );

        // A type the union does not list.
        assert_eq!(
            ActiveClaudeStreamBlock::started(sdk_block(
                serde_json::json!({"type": "new_block", "k": 1})
            ))
            .into_item(),
            Some(ClaudeStreamItem::Raw(
                serde_json::json!({"type": "new_block", "k": 1})
            ))
        );
    }

    /// The advisor's server tool use and its result, which the SDK keeps
    /// (`BetaServerToolName::Other`, `BetaContentBlock::Unknown`): the call
    /// is a server tool use (`claude.ts:2003-2014`), the result its carrier,
    /// as the transcript reads it, so the two stay paired.
    #[test]
    fn an_advisor_call_and_its_result_are_kept() {
        let call = ActiveClaudeStreamBlock::started(sdk_block(serde_json::json!({
            "type": "server_tool_use", "id": "srvtoolu_1", "name": "advisor", "input": {}
        })));
        assert!(matches!(
            call.into_item(),
            Some(ClaudeStreamItem::ToolUse { id, name, is_server: true, .. })
                if id == "srvtoolu_1" && name == "advisor"
        ));
        let result = ActiveClaudeStreamBlock::started(sdk_block(serde_json::json!({
            "type": "advisor_tool_result",
            "tool_use_id": "srvtoolu_1",
            "content": {"type": "advisor_result", "text": "advice"}
        })));
        assert!(matches!(
            result.into_item(),
            Some(ClaudeStreamItem::Advisor {
                tool_use_id,
                content: crate::types::message::AdvisorResult::Result { text },
            }) if tool_use_id == "srvtoolu_1" && text == "advice"
        ));
        // One the typed shape cannot hold — no `tool_use_id`, or a content
        // of no known shape — is kept as it came, not given a key.
        for kept in [
            serde_json::json!({
                "type": "advisor_tool_result",
                "content": {"type": "advisor_result", "text": "advice"}
            }),
            serde_json::json!({"type": "advisor_tool_result", "tool_use_id": "s", "content": {"k": 1}}),
        ] {
            assert_eq!(
                ActiveClaudeStreamBlock::started(sdk_block(kept.clone())).into_item(),
                Some(ClaudeStreamItem::Raw(kept))
            );
        }
    }

    // -- verify_api_key stub --

    #[test]
    fn verify_api_key_stub_does_not_perform_network_success() {
        let result = futures::executor::block_on(verify_api_key("sk-ant-test", false));
        assert!(result.is_err());
    }

    #[test]
    fn verify_api_key_non_interactive_skips_verification() {
        let result = futures::executor::block_on(verify_api_key("sk-ant-test", true));
        assert!(result.is_ok());
        assert!(result.unwrap());
    }

    // -- get_extra_body_params --

    #[test]
    fn get_extra_body_params_empty_when_no_env() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        // Temporarily ensure env var is not set
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
        let result = get_extra_body_params(None);
        assert!(result.is_empty());
    }

    #[test]
    fn get_extra_body_params_with_beta_headers() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
        let headers = vec!["beta-1".to_string(), "beta-2".to_string()];
        let result = get_extra_body_params(Some(&headers));
        let betas = result.get("anthropic_beta").unwrap();
        assert!(betas.is_array());
        assert_eq!(betas.as_array().unwrap().len(), 2);
    }

    #[test]
    fn get_extra_body_params_deduplicates_beta_headers() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set(
            "CLAUDE_CODE_EXTRA_BODY",
            r#"{"anthropic_beta":["existing-beta"]}"#,
        );
        let headers = vec!["existing-beta".to_string(), "new-beta".to_string()];
        let result = get_extra_body_params(Some(&headers));
        let betas = result.get("anthropic_beta").unwrap().as_array().unwrap();
        // Should have existing-beta (from env) + new-beta (deduped)
        assert_eq!(betas.len(), 2);
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_BODY");
    }

    // -- get_prompt_caching_enabled --

    #[test]
    fn prompt_caching_enabled_by_default() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("DISABLE_PROMPT_CACHING");
        assert!(get_prompt_caching_enabled("claude-sonnet-4-20250514"));
    }

    #[test]
    fn prompt_caching_disabled_globally() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("DISABLE_PROMPT_CACHING", "1");
        assert!(!get_prompt_caching_enabled("claude-sonnet-4-20250514"));
        crate::utils::process_env::remove("DISABLE_PROMPT_CACHING");
    }

    // -- get_cache_control --

    #[test]
    fn cache_control_default_is_ephemeral() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        crate::utils::process_env::remove("ENABLE_PROMPT_CACHING_1H_BEDROCK");
        let cc = get_cache_control(None, None);
        assert_eq!(cc.cache_type, "ephemeral");
        assert!(cc.ttl.is_none());
        assert!(cc.scope.is_none());
    }

    #[test]
    fn cache_control_global_scope() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("ENABLE_PROMPT_CACHING_1H_BEDROCK");
        let cc = get_cache_control(Some(CacheScope::Global), None);
        assert_eq!(cc.scope, Some(CacheScope::Global));
        assert_eq!(
            serde_json::to_value(&cc).unwrap()["scope"],
            serde_json::json!("global")
        );
        // CC `...(scope === 'global' && { scope })`: org is the API default
        // and never goes on the wire.
        assert!(
            get_cache_control(Some(CacheScope::Org), None)
                .scope
                .is_none()
        );
    }

    #[test]
    fn cache_control_1h_ttl_matches_official_bedrock_opt_in_and_allowlist_gate() {
        use crate::utils::model::providers::ApiProvider;

        assert!(should_1h_cache_ttl_with_inputs(
            ApiProvider::Bedrock,
            true,
            false,
            &[],
            None,
            false,
        ));
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::Bedrock,
            false,
            false,
            &["*".to_string()],
            Some("sdk"),
            false,
        ));
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::Vertex,
            false,
            false,
            &["sdk".to_string()],
            Some("sdk"),
            true,
        ));
        assert!(should_1h_cache_ttl_with_inputs(
            ApiProvider::Vertex,
            false,
            true,
            &["repl_main_thread*".to_string(), "sdk".to_string()],
            Some("repl_main_thread"),
            false,
        ));
        assert!(should_1h_cache_ttl_with_inputs(
            ApiProvider::Foundry,
            false,
            true,
            &["sdk".to_string()],
            Some("sdk"),
            false,
        ));
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::Foundry,
            false,
            true,
            &["agent:*".to_string()],
            Some("sdk"),
            true,
        ));
        // @cometix offset: first-party uses PromptCache1hConfig as the final
        // control. Empty allowlist + flag on = any querySource; a non-empty
        // list uses the official prefix-match rules.
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::FirstParty,
            false,
            true,
            &["*".to_string()],
            Some("sdk"),
            false,
        ));
        assert!(should_1h_cache_ttl_with_inputs(
            ApiProvider::FirstParty,
            false,
            false,
            &[],
            Some("repl_main_thread"),
            true,
        ));
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::FirstParty,
            false,
            true,
            &["*".to_string()],
            None,
            true,
        ));
        assert!(should_1h_cache_ttl_with_inputs(
            ApiProvider::FirstParty,
            false,
            false,
            &["repl_main_thread*".to_string()],
            Some("repl_main_thread"),
            true,
        ));
        assert!(!should_1h_cache_ttl_with_inputs(
            ApiProvider::FirstParty,
            false,
            false,
            &["repl_main_thread*".to_string()],
            Some("sdk"),
            true,
        ));
    }

    #[test]
    fn cache_control_sets_1h_ttl_for_bedrock_official_env_opt_in() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        crate::utils::process_env::set("ENABLE_PROMPT_CACHING_1H_BEDROCK", "1");

        let cc = get_cache_control(None, Some("compact"));
        assert_eq!(cc.ttl.as_deref(), Some("1h"));

        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("ENABLE_PROMPT_CACHING_1H_BEDROCK");
    }

    #[test]
    fn cache_control_1h_allowlist_ignores_growthbook_delivery() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-prompt-cache-1h-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create temp config dir");
        std::fs::write(
            root.join(".claude.json"),
            r#"{
                "cachedGrowthBookFeatures": {
                    "tengu_prompt_cache_1h_config": {
                        "allowlist": ["repl_main_thread*", "sdk"]
                    }
                },
                "growthBookOverrides": {
                    "tengu_prompt_cache_1h_config": {"allowlist": ["agent:*"]}
                }
            }"#,
        )
        .expect("write temp global config");

        crate::utils::process_env::set("CLAUDE_CONFIG_DIR", &root);
        crate::utils::process_env::set(
            "CLAUDE_INTERNAL_FC_OVERRIDES",
            r#"{"tengu_prompt_cache_1h_config":{"allowlist":["sdk"]}}"#,
        );
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");
        crate::utils::process_env::remove("ENABLE_PROMPT_CACHING_1H_BEDROCK");

        crate::utils::settings::settings_cache::reset_settings_cache();
        for source in [
            crate::utils::settings::SettingSource::User,
            crate::utils::settings::SettingSource::Project,
            crate::utils::settings::SettingSource::Local,
            crate::utils::settings::SettingSource::Flag,
            crate::utils::settings::SettingSource::Policy,
        ] {
            crate::utils::settings::settings_cache::set_cached_settings_for_source(source, None);
        }

        // Official fallback `{}` keeps the non-1P allowlist empty. GrowthBook
        // disk/env payloads stay inert. First-party follows PromptCache1hConfig
        // (currently off), so ttl stays omitted here.
        assert!(prompt_cache_1h_allowlist().is_empty());
        assert!(
            get_cache_control(None, Some("repl_main_thread:main"))
                .ttl
                .is_none()
        );
        assert!(get_cache_control(None, Some("sdk")).ttl.is_none());
        assert!(
            get_cache_control(None, Some("agent:general-purpose"))
                .ttl
                .is_none()
        );

        // Official Bedrock env opt-in still drives 1h for that provider.
        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        crate::utils::process_env::set("ENABLE_PROMPT_CACHING_1H_BEDROCK", "1");
        assert_eq!(
            get_cache_control(None, Some("sdk")).ttl.as_deref(),
            Some("1h")
        );

        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("ENABLE_PROMPT_CACHING_1H_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CONFIG_DIR");
        crate::utils::process_env::remove("CLAUDE_INTERNAL_FC_OVERRIDES");
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_control_1h_allowlist_reads_settings_not_growthbook() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        struct ResetCache;
        impl Drop for ResetCache {
            fn drop(&mut self) {
                crate::utils::settings::settings_cache::reset_settings_cache();
            }
        }
        let _reset = ResetCache;
        for source in [
            crate::utils::settings::SettingSource::User,
            crate::utils::settings::SettingSource::Project,
            crate::utils::settings::SettingSource::Local,
            crate::utils::settings::SettingSource::Flag,
            crate::utils::settings::SettingSource::Policy,
        ] {
            crate::utils::settings::settings_cache::set_cached_settings_for_source(source, None);
        }
        crate::utils::settings::settings_cache::set_cached_settings_for_source(
            crate::utils::settings::SettingSource::User,
            Some(crate::utils::settings::types::SettingsJson {
                prompt_cache_1h: Some(crate::utils::settings::types::PromptCache1hSettings {
                    allowlist: Some(vec!["sdk".into(), "repl_main_thread*".into()]),
                }),
                ..Default::default()
            }),
        );
        assert_eq!(
            prompt_cache_1h_allowlist(),
            vec!["sdk".to_string(), "repl_main_thread*".to_string()]
        );
    }

    // -- configure_effort_params --

    #[test]
    fn configure_effort_params_named_effort() {
        let mut output_config = serde_json::Map::new();
        let mut extra = serde_json::Map::new();
        let mut betas = Vec::new();
        let effort = EffortValue::Named("high".to_string());

        configure_effort_params(
            Some(&effort),
            &mut output_config,
            &mut extra,
            &mut betas,
            "claude-sonnet-4-6-20260101",
        );

        assert_eq!(
            output_config.get("effort").unwrap(),
            &JsonValue::String("high".to_string())
        );
        assert!(betas.contains(&EFFORT_BETA_HEADER.to_string()));
    }

    #[test]
    fn configure_effort_params_skips_if_already_set() {
        let mut output_config = serde_json::Map::new();
        output_config.insert("effort".to_string(), JsonValue::String("low".to_string()));
        let mut extra = serde_json::Map::new();
        let mut betas = Vec::new();

        configure_effort_params(
            Some(&EffortValue::Named("high".to_string())),
            &mut output_config,
            &mut extra,
            &mut betas,
            "claude-sonnet-4-6-20260101",
        );

        // Should not overwrite existing effort
        assert_eq!(
            output_config.get("effort").unwrap(),
            &JsonValue::String("low".to_string())
        );
        assert!(betas.is_empty());
    }

    // -- configure_task_budget_params --

    #[test]
    fn configure_task_budget_params_basic() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let mut output_config = serde_json::Map::new();
        let mut betas = Vec::new();
        let budget = TaskBudget {
            total: 100_000,
            remaining: Some(50_000),
        };

        // Set up env so should_include_first_party_only_betas returns true
        crate::utils::process_env::set("ANTHROPIC_API_KEY", "sk-ant-test-key");
        configure_task_budget_params(Some(&budget), &mut output_config, &mut betas);
        crate::utils::process_env::remove("ANTHROPIC_API_KEY");

        let task_budget = output_config.get("task_budget").unwrap();
        assert_eq!(
            task_budget.get("type").unwrap(),
            &JsonValue::String("tokens".to_string())
        );
        assert_eq!(task_budget.get("total").unwrap(), 100_000);
        assert_eq!(task_budget.get("remaining").unwrap(), 50_000);
        assert!(betas.contains(&TASK_BUDGETS_BETA_HEADER.to_string()));
    }

    // -- update_usage --

    #[test]
    fn update_usage_preserves_input_on_zero() {
        let usage = NonNullableUsage {
            input_tokens: 1000,
            output_tokens: 500,
            ..Default::default()
        };

        // Simulate a message_delta with input_tokens=0 (should not overwrite)
        let mut delta = serde_json::Map::new();
        delta.insert("input_tokens".to_string(), JsonValue::from(0u64));
        delta.insert("output_tokens".to_string(), JsonValue::from(750u64));

        let updated = update_usage(&usage, Some(&delta));
        assert_eq!(updated.input_tokens, 1000); // Preserved
        assert_eq!(updated.output_tokens, 750); // Updated
    }

    #[test]
    fn update_usage_with_none_returns_clone() {
        let usage = NonNullableUsage {
            input_tokens: 42,
            output_tokens: 17,
            ..Default::default()
        };
        let result = update_usage(&usage, None);
        assert_eq!(result, usage);
    }

    /// CC `claude.ts:2956-2964`, `:2985`: a `message_delta`'s usage has
    /// `cache_creation` and `speed`, which the SDK's `BetaMessageDeltaUsage`
    /// does not declare ("missing cache_creation, but it's real!"). The
    /// stream loop reads them from the event's JSON, and the SDK keeps them.
    #[test]
    fn a_message_delta_usage_s_undeclared_fields_reach_the_usage_like_official() {
        let event: anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent =
            serde_json::from_value(serde_json::json!({
                "type": "message_delta",
                "delta": {"container": null, "stop_reason": "end_turn", "stop_sequence": null},
                "usage": {
                    "output_tokens": 7,
                    "cache_creation": {"ephemeral_1h_input_tokens": 3, "ephemeral_5m_input_tokens": 4},
                    "speed": "fast"
                }
            }))
            .unwrap();
        // As the stream loop takes it.
        let beta_event = serde_json::to_value(&event).unwrap();
        let updated = update_usage(
            &NonNullableUsage::default(),
            beta_event.get("usage").and_then(JsonValue::as_object),
        );
        assert_eq!(updated.output_tokens, 7);
        assert_eq!(updated.cache_creation.ephemeral_1h_input_tokens, 3);
        assert_eq!(updated.cache_creation.ephemeral_5m_input_tokens, 4);
        assert_eq!(updated.speed.as_deref(), Some("fast"));
    }

    /// CC yields the part as it came (`claude.ts:2299-2303`): each `null`
    /// stays `null` and each key left out stays out, as the stream loop
    /// writes the event it read.
    #[test]
    fn a_yielded_stream_event_has_the_nulls_and_missing_keys_of_the_part_like_official() {
        for part in [
            serde_json::json!({
                "type": "message_start",
                "message": {
                    "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
                    "content": [], "stop_reason": null, "stop_sequence": null,
                    "usage": {"input_tokens": 3, "output_tokens": 1,
                              "cache_creation_input_tokens": null, "service_tier": "standard"}
                }
            }),
            serde_json::json!({
                "type": "content_block_start", "index": 0,
                "content_block": {"type": "text", "text": "", "citations": null}
            }),
            serde_json::json!({
                "type": "content_block_start", "index": 1,
                "content_block": {"type": "thinking", "thinking": ""}
            }),
            serde_json::json!({
                "type": "content_block_delta", "index": 0,
                "delta": {"type": "citations_delta", "citation": {
                    "type": "char_location", "cited_text": "c", "document_index": 0,
                    "document_title": null, "end_char_index": 1, "start_char_index": 0
                }}
            }),
            serde_json::json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 7, "input_tokens": null}
            }),
        ] {
            let event: anthropic_sdk::resources::beta::messages::BetaMessageStreamEvent =
                serde_json::from_value(part.clone()).unwrap();
            assert_eq!(serde_json::to_value(&event).unwrap(), part);
        }
    }

    // -- accumulate_usage --

    #[test]
    fn accumulate_usage_sums_tokens() {
        let total = NonNullableUsage {
            input_tokens: 100,
            output_tokens: 200,
            cache_creation_input_tokens: 50,
            cache_read_input_tokens: 30,
            server_tool_use: ServerToolUse {
                web_search_requests: 1,
                web_fetch_requests: 2,
            },
            ..Default::default()
        };

        let msg = NonNullableUsage {
            input_tokens: 50,
            output_tokens: 100,
            cache_creation_input_tokens: 25,
            cache_read_input_tokens: 15,
            server_tool_use: ServerToolUse {
                web_search_requests: 1,
                web_fetch_requests: 0,
            },
            service_tier: Some("standard".to_string()),
            inference_geo: Some("us-east-1".to_string()),
            ..Default::default()
        };

        let result = accumulate_usage(&total, &msg);
        assert_eq!(result.input_tokens, 150);
        assert_eq!(result.output_tokens, 300);
        assert_eq!(result.cache_creation_input_tokens, 75);
        assert_eq!(result.cache_read_input_tokens, 45);
        assert_eq!(result.server_tool_use.web_search_requests, 2);
        assert_eq!(result.server_tool_use.web_fetch_requests, 2);
        assert_eq!(result.service_tier.as_deref(), Some("standard"));
        assert_eq!(result.inference_geo.as_deref(), Some("us-east-1"));
    }

    // -- adjust_params_for_non_streaming --

    #[test]
    fn adjust_params_caps_max_tokens() {
        let params = NonStreamingParams {
            max_tokens: 128_000,
            thinking: None,
            extra: HashMap::new(),
        };

        let adjusted = adjust_params_for_non_streaming(&params, MAX_NON_STREAMING_TOKENS);
        assert_eq!(adjusted.max_tokens, MAX_NON_STREAMING_TOKENS);
    }

    #[test]
    fn adjust_params_caps_thinking_budget() {
        let params = NonStreamingParams {
            max_tokens: 128_000,
            thinking: Some(ThinkingConfig::Enabled {
                budget_tokens: Some(100_000),
            }),
            extra: HashMap::new(),
        };

        let adjusted = adjust_params_for_non_streaming(&params, MAX_NON_STREAMING_TOKENS);
        assert_eq!(adjusted.max_tokens, MAX_NON_STREAMING_TOKENS);
        match adjusted.thinking.unwrap() {
            ThinkingConfig::Enabled { budget_tokens } => {
                assert_eq!(budget_tokens.unwrap(), MAX_NON_STREAMING_TOKENS as i64 - 1);
            }
            _ => panic!("Expected Enabled thinking config"),
        }
    }

    #[test]
    fn adjust_params_preserves_adaptive_thinking() {
        let params = NonStreamingParams {
            max_tokens: 128_000,
            thinking: Some(ThinkingConfig::Adaptive),
            extra: HashMap::new(),
        };

        let adjusted = adjust_params_for_non_streaming(&params, MAX_NON_STREAMING_TOKENS);
        assert!(matches!(adjusted.thinking, Some(ThinkingConfig::Adaptive)));
    }

    /// CC `claude.ts:2551`, `:2650` `yield* executeNonStreamingRequest(...)`:
    /// the non-streaming fallback's retry messages reach the query's item
    /// channel, all of them before the request returns. (Previously they went
    /// into a channel nobody read, which blocked the retry loop on its ninth.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn non_streaming_fallback_passes_its_retry_messages_on_like_official() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-non-streaming-retry-forward-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        // Two 500s, then a message.
        let server = tokio::spawn(async move {
            for request_index in 0.. {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let body_start = loop {
                    let count = socket.read(&mut buffer).await.unwrap_or(0);
                    if count == 0 {
                        break None;
                    }
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break Some(end + 4);
                    }
                };
                let Some(body_start) = body_start else {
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
                let (status, body) = if request_index < 2 {
                    (
                        "500 Internal Server Error",
                        serde_json::json!({
                            "type": "error",
                            "error": {"type": "api_error", "message": "boom"}
                        }),
                    )
                } else {
                    (
                        "200 OK",
                        serde_json::json!({
                            "id": "msg_retry_forward",
                            "type": "message",
                            "role": "assistant",
                            "model": "claude-sonnet-4-20250514",
                            "content": [{"type": "text", "text": "ok"}],
                            "stop_reason": "end_turn",
                            "stop_sequence": null,
                            "usage": {"input_tokens": 1, "output_tokens": 1}
                        }),
                    )
                };
                let body = body.to_string();
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        let _guards = [
            EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "test-token"),
            EnvVarGuard::set("ANTHROPIC_BASE_URL", &base_url),
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_dir),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::unset("CLAUDE_CODE_MAX_RETRIES"),
        ];
        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));

        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let result = execute_non_streaming_request_with_initial_consecutive_529_errors(
            "claude-sonnet-4-20250514",
            "repl_main_thread",
            None,
            &ThinkingConfig::Disabled,
            None,
            || {
                Ok(serde_json::json!({
                    "max_tokens": 1024,
                    "messages": [{"role": "user", "content": "hi"}]
                }))
            },
            |_| {},
            None,
            None,
            Some("repl_main_thread"),
            || Ok(anthropic_sdk::RequestOptions::default()),
            None,
            Some(tx),
        )
        .await;
        server.abort();
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        result.expect("the third attempt succeeds");
        let mut attempts = Vec::new();
        while let Ok(item) = rx.try_recv() {
            match item {
                QueryModelStreamItem::SystemApiError(
                    crate::types::message::SystemMessage::ApiError { retry_attempt, .. },
                ) => attempts.push(retry_attempt),
                _ => panic!("only retry messages travel here"),
            }
        }
        assert_eq!(attempts, [1, 2]);
    }

    /// One scripted reply of [`RetryStub`].
    #[derive(Clone, Copy)]
    enum StubReply {
        /// 500 with `retry-after: 0`, so `withRetry` does not sleep.
        ServerError,
        /// 529 overloaded with `retry-after: 0`.
        Overloaded,
        /// 404, which `withRetry` does not retry.
        NotFound,
        /// 429, which `withRetry` does not retry for a subscriber.
        RateLimited,
        /// A one-block text message over SSE.
        Message,
        /// The same message as a plain JSON body, for a non-streaming request.
        JsonMessage,
        /// 400 `input length and max_tokens exceed context limit: 195000 +
        /// 8000 > 200000`; `withRetry` retries it with `maxTokensOverride`
        /// 4000 and yields no retry message.
        ContextOverflow,
        /// [`Self::Message`] stopping on `max_tokens`.
        MaxTokensMessage,
        /// [`Self::Message`] stopping on the beta-only
        /// `model_context_window_exceeded`.
        ContextWindowExceededMessage,
        /// [`Self::Message`] stopping on `refusal`; the response reports
        /// model `claude-sonnet-4-20250514`.
        RefusalMessage,
        /// [`Self::Message`] from `claude-opus-4-6` whose `message_start`
        /// usage says `speed: "fast"`.
        FastMessage,
        /// [`Self::Message`] whose headers say the unified limit is rejected.
        RejectedMessage,
        /// [`Self::JsonMessage`] whose headers say the unified limit is
        /// rejected.
        RejectedJsonMessage,
        /// A stream that sends `message_start` and `message_stop` only.
        EmptyMessage,
        /// A stream whose `mcp_tool_use` block, kept as it came, is sent an
        /// `input_json_delta`, then stops as if complete.
        MismatchedDeltaMessage,
    }

    impl StubReply {
        /// Whether `withRetry` may answer this reply with a retry message.
        fn is_retried(self) -> bool {
            matches!(self, Self::ServerError | Self::Overloaded)
        }
    }

    /// A local Messages endpoint for the retry pipeline tests. Request `n`
    /// (from 0) gets `replies[n]`, but only once the test has acknowledged a
    /// retry message for every retried reply before it: no reply can overtake
    /// the retry message that announced it, so every acknowledged message
    /// reached the caller while the retry loop was still running.
    struct RetryStub {
        base_url: String,
        acks: tokio::sync::mpsc::UnboundedSender<u32>,
        first_request: tokio::sync::oneshot::Receiver<()>,
        server: tokio::task::JoinHandle<()>,
        /// Each request's JSON body, in the order they arrived.
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    }

    impl RetryStub {
        async fn start(replies: Vec<StubReply>) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let (acks, mut ack_rx) = tokio::sync::mpsc::unbounded_channel::<u32>();
            let (first_request_tx, first_request) = tokio::sync::oneshot::channel();
            let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let received = bodies.clone();
            let server = tokio::spawn(async move {
                let mut first_request_tx = Some(first_request_tx);
                let mut acknowledged = 0u32;
                let mut retried_replies = 0u32;
                for reply in replies {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 4096];
                    let body_start = loop {
                        let count = socket.read(&mut buffer).await.unwrap_or(0);
                        if count == 0 {
                            return;
                        }
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                        {
                            break end + 4;
                        }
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
                            return;
                        }
                        request.extend_from_slice(&buffer[..count]);
                    }
                    if let Ok(body) = serde_json::from_slice(&request[body_start..]) {
                        received.lock().unwrap().push(body);
                    }
                    if let Some(tx) = first_request_tx.take() {
                        let _ = tx.send(());
                    }
                    while acknowledged < retried_replies {
                        let Some(attempt) = ack_rx.recv().await else {
                            return;
                        };
                        acknowledged = acknowledged.max(attempt);
                    }
                    if reply.is_retried() {
                        retried_replies += 1;
                    }
                    let error_reply = |status: &str, kind: &str| {
                        let body = serde_json::json!({
                            "type": "error",
                            "error": {"type": kind, "message": "boom"}
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nretry-after: 0\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    let response = match reply {
                        StubReply::ServerError => {
                            error_reply("500 Internal Server Error", "api_error")
                        }
                        StubReply::Overloaded => error_reply("529 Overloaded", "overloaded_error"),
                        StubReply::NotFound => error_reply("404 Not Found", "not_found_error"),
                        StubReply::RateLimited => {
                            error_reply("429 Too Many Requests", "rate_limit_error")
                        }
                        StubReply::JsonMessage | StubReply::RejectedJsonMessage => {
                            let body = serde_json::json!({
                                "id": "msg_retry_stub",
                                "type": "message",
                                "role": "assistant",
                                "model": "claude-sonnet-4-20250514",
                                "content": [{"type": "text", "text": "ok"}],
                                "stop_reason": "end_turn",
                                "stop_sequence": null,
                                "usage": {"input_tokens": 1, "output_tokens": 1}
                            })
                            .to_string();
                            let quota = if matches!(reply, StubReply::RejectedJsonMessage) {
                                "anthropic-ratelimit-unified-status: rejected\r\n"
                            } else {
                                ""
                            };
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n{quota}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        StubReply::MismatchedDeltaMessage => {
                            let body = [
                                serde_json::json!({"type":"message_start","message":{"id":"msg_retry_stub","type":"message","role":"assistant","model":"claude-sonnet-4-20250514","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":0}}}),
                                serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"mcp_tool_use","id":"mcptoolu_1","name":"q","server_name":"s","input":{}}}),
                                serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"q\":1}"}}),
                                serde_json::json!({"type":"content_block_stop","index":0}),
                                serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":1}}),
                                serde_json::json!({"type":"message_stop"}),
                            ]
                            .iter()
                            .map(|event| {
                                format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())
                            })
                            .collect::<String>();
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nrequest-id: req_retry_stub\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        StubReply::EmptyMessage => {
                            let body = [
                                serde_json::json!({"type":"message_start","message":{"id":"msg_retry_stub","type":"message","role":"assistant","model":"claude-sonnet-4-20250514","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":0}}}),
                                serde_json::json!({"type":"message_stop"}),
                            ]
                            .iter()
                            .map(|event| {
                                format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())
                            })
                            .collect::<String>();
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nrequest-id: req_retry_stub\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        StubReply::ContextOverflow => {
                            let body = serde_json::json!({
                                "type": "error",
                                "error": {
                                    "type": "invalid_request_error",
                                    "message": "input length and `max_tokens` exceed context limit: 195000 + 8000 > 200000"
                                }
                            })
                            .to_string();
                            format!(
                                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        StubReply::Message
                        | StubReply::MaxTokensMessage
                        | StubReply::ContextWindowExceededMessage
                        | StubReply::RefusalMessage
                        | StubReply::FastMessage
                        | StubReply::RejectedMessage => {
                            let stop_reason = match reply {
                                StubReply::MaxTokensMessage => "max_tokens",
                                StubReply::ContextWindowExceededMessage => {
                                    "model_context_window_exceeded"
                                }
                                StubReply::RefusalMessage => "refusal",
                                _ => "end_turn",
                            };
                            let (model, usage) = if matches!(reply, StubReply::FastMessage) {
                                (
                                    "claude-opus-4-6",
                                    serde_json::json!({"input_tokens":1,"output_tokens":0,"speed":"fast"}),
                                )
                            } else {
                                (
                                    "claude-sonnet-4-20250514",
                                    serde_json::json!({"input_tokens":1,"output_tokens":0}),
                                )
                            };
                            let quota = if matches!(reply, StubReply::RejectedMessage) {
                                "anthropic-ratelimit-unified-status: rejected\r\n"
                            } else {
                                ""
                            };
                            let body = [
                                serde_json::json!({"type":"message_start","message":{"id":"msg_retry_stub","type":"message","role":"assistant","model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":usage}}),
                                serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                                serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}),
                                serde_json::json!({"type":"content_block_stop","index":0}),
                                serde_json::json!({"type":"message_delta","delta":{"stop_reason":stop_reason,"stop_sequence":null},"usage":{"output_tokens":1}}),
                                serde_json::json!({"type":"message_stop"}),
                            ]
                            .iter()
                            .map(|event| {
                                format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())
                            })
                            .collect::<String>();
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nrequest-id: req_retry_stub\r\n{quota}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });
            Self {
                base_url,
                acks,
                first_request,
                server,
                bodies,
            }
        }

        /// Opens the stream the way `query.rs` does and returns the receiver,
        /// failing if a request reaches the endpoint first: CC's caller holds
        /// the generator before `withRetry` makes its first attempt.
        async fn open(
            &mut self,
            options: &Options,
        ) -> tokio::sync::mpsc::Receiver<QueryModelStreamItem> {
            let messages = vec![Message::User(crate::utils::messages::create_user_message(
                "hi".to_string(),
            ))];
            self.open_messages(options, &messages).await
        }

        /// [`Self::open`] for these messages.
        async fn open_messages(
            &mut self,
            options: &Options,
            messages: &[Message],
        ) -> tokio::sync::mpsc::Receiver<QueryModelStreamItem> {
            let system_prompt: SystemPrompt = Vec::new();
            let call = query_model_with_streaming(
                messages,
                &system_prompt,
                &ThinkingConfig::Disabled,
                &[],
                options,
            );
            tokio::pin!(call);
            tokio::select! {
                biased;
                rx = &mut call => rx.expect("opening the stream is not where errors surface"),
                _ = &mut self.first_request => {
                    panic!("a request reached the endpoint before the caller held the stream")
                }
            }
        }
    }

    impl Drop for RetryStub {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// Env for the retry pipeline tests; dropped after the stub.
    fn retry_stub_env(
        base_url: &str,
        config_dir: &std::path::Path,
        max_retries: Option<&str>,
    ) -> Vec<EnvVarGuard> {
        let guards = vec![
            EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "test-token"),
            EnvVarGuard::set("ANTHROPIC_BASE_URL", base_url),
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", config_dir),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK"),
            match max_retries {
                Some(value) => EnvVarGuard::set("CLAUDE_CODE_MAX_RETRIES", value),
                None => EnvVarGuard::unset("CLAUDE_CODE_MAX_RETRIES"),
            },
        ];
        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        guards
    }

    /// Reads the stream to its end, acknowledging each retry message to the
    /// stub, and names what arrived in order.
    async fn read_retry_pipeline(
        stub: &RetryStub,
        rx: &mut tokio::sync::mpsc::Receiver<QueryModelStreamItem>,
    ) -> Vec<String> {
        let mut seen = Vec::new();
        while let Some(item) = rx.recv().await {
            match item {
                QueryModelStreamItem::SystemApiError(
                    crate::types::message::SystemMessage::ApiError { retry_attempt, .. },
                ) => {
                    seen.push(format!("retry {retry_attempt}"));
                    let _ = stub.acks.send(retry_attempt);
                }
                QueryModelStreamItem::Assistant(_) => seen.push("assistant".to_string()),
                QueryModelStreamItem::SystemError(_) => seen.push("error".to_string()),
                QueryModelStreamItem::ModelFallback { .. } => {
                    seen.push("model fallback".to_string())
                }
                QueryModelStreamItem::StreamingFallback => {
                    seen.push("streaming fallback".to_string())
                }
                _ => {}
            }
        }
        seen
    }

    /// CC `claude.ts:1848-1856`: each retry message is yielded while
    /// `withRetry` is still working toward the stream, so it reaches the
    /// caller before the next attempt is answered, and the stream follows.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_messages_reach_the_caller_while_the_stream_opens_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![
            StubReply::ServerError,
            StubReply::ServerError,
            StubReply::Message,
        ])
        .await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["retry 1", "retry 2", "assistant"]);
    }

    /// CC `claude.ts:2750-2807`: once the retries run out, the error is yielded
    /// after the retry messages instead of being thrown, so the caller sees
    /// every retry message and then the error, in the same stream. The error
    /// is `getAssistantMessageFromError` over the unwrapped `originalError`:
    /// a 500 lands on the generic branch.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_that_fails_for_good_is_yielded_after_its_retries_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::ServerError; 3]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, Some("2"));

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let mut seen = Vec::new();
        let mut yielded_error = None;
        while let Some(item) = rx.recv().await {
            match item {
                QueryModelStreamItem::SystemApiError(
                    crate::types::message::SystemMessage::ApiError { retry_attempt, .. },
                ) => {
                    seen.push(format!("retry {retry_attempt}"));
                    let _ = stub.acks.send(retry_attempt);
                }
                QueryModelStreamItem::SystemError(error) => {
                    seen.push("error".to_string());
                    yielded_error = Some(error);
                }
                _ => {}
            }
        }
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["retry 1", "retry 2", "error"]);
        let error = yielded_error.expect("the final error is yielded");
        assert!(
            error.content.starts_with("API Error: 500 ") && error.content.contains("boom"),
            "{}",
            error.content
        );
        assert_eq!(error.error, "unknown");
        assert_eq!(error.api_error, "");
        assert_eq!(error.error_details, None);
    }

    /// Opens a stub stream with `replies` and returns every `SystemError`
    /// the query yields.
    async fn stub_system_errors(
        replies: Vec<StubReply>,
        model: &str,
    ) -> Vec<SystemApiErrorMessage> {
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(replies).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let options = Options::new(model.to_string(), "repl_main_thread".to_string());
        let mut rx = stub.open(&options).await;
        let mut errors = Vec::new();
        while let Some(item) = rx.recv().await {
            if let QueryModelStreamItem::SystemError(error) = item {
                errors.push(error);
            }
        }
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);
        errors
    }

    /// CC `claude.ts:1591-1594`, `:1800`, `:2268-2276`: the max_tokens
    /// message reports `params.max_tokens` of the attempt that streamed, so a
    /// context-overflow retry's `maxTokensOverride` (here 200000 - 195000 -
    /// 1000) is the number shown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_max_tokens_message_reports_the_retried_attempts_limit_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let errors = stub_system_errors(
            vec![StubReply::ContextOverflow, StubReply::MaxTokensMessage],
            "claude-sonnet-4-20250514",
        )
        .await;

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].content,
            "API Error: Claude's response exceeded the 4000 output token maximum. To configure this behavior, set the CLAUDE_CODE_MAX_OUTPUT_TOKENS environment variable."
        );
        assert_eq!(errors[0].api_error, "max_output_tokens");
        // CC `:2266-2269`.
        assert_eq!(
            queued_events_named("tengu_max_tokens_reached"),
            [serde_json::json!({"max_tokens": 4000})]
        );
    }

    /// CC `claude.ts:2279-2292`: a response the context window cut off
    /// yields the `max_output_tokens` error that `max_tokens` recovery reads,
    /// and logs the attempt's limit and the output so far (the
    /// `message_delta` usage, merged first).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_context_window_cut_yields_the_max_output_tokens_error_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let errors = stub_system_errors(
            vec![
                StubReply::ContextOverflow,
                StubReply::ContextWindowExceededMessage,
            ],
            "claude-sonnet-4-20250514",
        )
        .await;

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].content,
            "API Error: The model has reached its context window limit."
        );
        assert_eq!(errors[0].api_error, "max_output_tokens");
        assert_eq!(errors[0].error, "max_output_tokens");
        assert_eq!(errors[0].error_details, None);
        assert_eq!(
            queued_events_named("tengu_context_window_exceeded"),
            [serde_json::json!({"max_tokens": 4000, "output_tokens": 1})]
        );
        assert!(queued_events_named("tengu_max_tokens_reached").is_empty());
    }

    /// CC `claude.ts:2258-2261` hands `getErrorMessageIfRefusal` the
    /// requested `options.model`, not the one the response names: asking for
    /// Opus gets the switch-to-Sonnet suggestion even when the stream reports
    /// Sonnet.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refusal_names_the_requested_model_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let errors = stub_system_errors(vec![StubReply::RefusalMessage], "claude-opus-4-6").await;

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]
                .content
                .ends_with(" If you are seeing this refusal repeatedly, try running /model claude-sonnet-4-20250514 to switch models."),
            "{}",
            errors[0].content
        );
        assert_eq!(errors[0].error, "invalid_request");
    }

    /// CC `claude.ts:2794-2799`: a user abort while retrying yields nothing
    /// more; the stream just ends, and `query.ts:1015` takes it from there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_abort_while_retrying_ends_the_stream_without_an_error_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        // The second reply is never sent: the abort lands first.
        let mut stub = RetryStub::start(vec![StubReply::ServerError, StubReply::Message]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let controller = crate::tool::AbortController::default();
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.abort_signal = Some(controller.signal());
        let mut rx = stub.open(&options).await;
        let mut seen = Vec::new();
        while let Some(item) = rx.recv().await {
            match item {
                QueryModelStreamItem::SystemApiError(
                    crate::types::message::SystemMessage::ApiError { retry_attempt, .. },
                ) => {
                    seen.push(format!("retry {retry_attempt}"));
                    controller.abort();
                }
                QueryModelStreamItem::Assistant(_) => seen.push("assistant".to_string()),
                QueryModelStreamItem::SystemError(_) => seen.push("error".to_string()),
                _ => {}
            }
        }
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["retry 1"]);
    }

    /// CC `claude.ts:2607-2618`: a 404 at stream creation falls back to a
    /// non-streaming request. `disableFallback` is a local of the mid-stream
    /// catch (`:2469-2476`), so this branch never reads it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_404_at_stream_open_falls_back_even_with_the_fallback_disabled_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::NotFound, StubReply::JsonMessage]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let _disabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1");

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["streaming fallback", "assistant"]);
    }

    /// CC sends the messages as built to the stream and to its non-streaming
    /// fallback alike (`claude.ts:1822-1834`, `:2650-2660`): a block the
    /// typed request params do not describe is in both bodies, where the
    /// request failed before it was sent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_stream_and_its_fallback_send_the_messages_as_built() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::NotFound, StubReply::JsonMessage]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let image = serde_json::json!(
            {"type": "image", "source": {"type": "file", "file_id": "file_1"}}
        );
        // The beta request types read this one, but write its nulls as
        // left out.
        let document = serde_json::json!({
            "type": "document",
            "source": {"type": "text", "media_type": "text/plain", "data": "notes"},
            "citations": null,
            "title": null
        });
        let mut message = crate::utils::messages::create_user_message("what is this".to_string());
        for block in [&document, &image] {
            message.content.insert(
                0,
                crate::types::message::UserContent::from_content_block(block.clone(), false),
            );
        }

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub
            .open_messages(&options, &[Message::User(message)])
            .await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        let bodies = stub.bodies.lock().unwrap().clone();
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["streaming fallback", "assistant"]);
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["stream"], true);
        assert_eq!(bodies[1]["stream"], false);
        for body in &bodies {
            let blocks = body["messages"][0]["content"].as_array().unwrap();
            assert!(blocks.contains(&image), "{body}");
            assert!(blocks.contains(&document), "{body}");
        }
    }

    /// The events `logEvent` queued under `name`, oldest first.
    fn queued_events_named(name: &str) -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(event, _)| event == name)
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `tokensToUSDCost` for the stub's one input and one output token at
    /// Sonnet 4's `COST_TIER_3_15`, in CC's order of operations.
    fn stub_message_cost() -> f64 {
        (1.0 / 1_000_000.0) * 3.0
            + (1.0 / 1_000_000.0) * 15.0
            + (0.0 / 1_000_000.0) * 0.3
            + (0.0 / 1_000_000.0) * 3.75
            + 0.0 * 0.01
    }

    /// CC `claude.ts:2213-2256`, `:2852-2885`: the stream's `message_delta`
    /// is priced into the session, and the finished request is logged once,
    /// after `logAPIQuery`, with that cost, the stream's request id, its stop
    /// reason and a time to first token.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_stream_is_priced_and_logged_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::Message]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let cost_before = crate::bootstrap::state::get_total_cost_usd();

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["assistant"]);
        assert_eq!(
            crate::bootstrap::state::get_total_cost_usd() - cost_before,
            stub_message_cost()
        );
        let events = crate::services::analytics::queued_events_for_test();
        let query_at = events
            .iter()
            .position(|(name, _)| name == "tengu_api_query")
            .expect("the request is logged before it is sent");
        let success_at = events
            .iter()
            .position(|(name, _)| name == "tengu_api_success")
            .expect("the finished request is logged");
        assert!(query_at < success_at);
        let successes = queued_events_named("tengu_api_success");
        assert_eq!(successes.len(), 1);
        let success = &successes[0];
        assert_eq!(success["costUSD"], serde_json::json!(stub_message_cost()));
        assert_eq!(success["model"], "claude-sonnet-4-20250514");
        assert_eq!(success["inputTokens"], 1);
        assert_eq!(success["outputTokens"], 1);
        assert_eq!(success["attempt"], 1);
        assert_eq!(success["requestId"], "req_retry_stub");
        assert_eq!(success["stop_reason"], "end_turn");
        assert_eq!(success["didFallBackToNonStreaming"], false);
        assert!(success["ttftMs"].is_u64());
        assert!(
            success["durationMsIncludingRetries"].as_u64().unwrap()
                >= success["durationMs"].as_u64().unwrap()
        );
        assert!(queued_events_named("tengu_api_error").is_empty());
        assert!(crate::bootstrap::state::get_last_api_completion_timestamp().is_some());
    }

    /// CC `claude.ts:2817-2830`: the 404 fallback's message is priced in the
    /// `finally`, and the success log says it fell back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_404_fallback_is_priced_and_logged_as_a_fallback_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::NotFound, StubReply::JsonMessage]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let cost_before = crate::bootstrap::state::get_total_cost_usd();

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["streaming fallback", "assistant"]);
        assert_eq!(
            crate::bootstrap::state::get_total_cost_usd() - cost_before,
            stub_message_cost()
        );
        let successes = queued_events_named("tengu_api_success");
        assert_eq!(successes.len(), 1);
        assert_eq!(successes[0]["didFallBackToNonStreaming"], true);
        assert_eq!(
            successes[0]["costUSD"],
            serde_json::json!(stub_message_cost())
        );
        assert_eq!(successes[0]["stop_reason"], "end_turn");
        // No stream ever opened, so no stream request id.
        assert!(successes[0].get("requestId").is_none());
        assert!(queued_events_named("tengu_api_error").is_empty());
    }

    /// CC `claude.ts:2776-2800`: a user abort reaches the outer catch, which
    /// logs it as the request's error and yields nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_abort_while_retrying_is_logged_as_the_request_s_error_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::ServerError, StubReply::Message]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let controller = crate::tool::AbortController::default();
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.abort_signal = Some(controller.signal());
        let mut rx = stub.open(&options).await;
        while let Some(item) = rx.recv().await {
            if matches!(item, QueryModelStreamItem::SystemApiError(_)) {
                controller.abort();
            }
        }
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        // Which attempt the abort lands in (the retry's sleep or its request)
        // is the scheduler's, so `attempt` is not pinned.
        let errors = queued_events_named("tengu_api_error");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["model"], "claude-sonnet-4-20250514");
        assert_eq!(errors[0]["didFallBackToNonStreaming"], false);
        assert!(queued_events_named("tengu_api_success").is_empty());
    }

    /// CC `claude.ts:2603-2605`: the model fallback signal is rethrown before
    /// the outer catch's logging, so it is not the request's error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_model_fallback_is_not_logged_as_an_api_error_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::Overloaded; 3]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let mut options = Options::new(
            "claude-opus-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.fallback_model = Some("claude-sonnet-4-20250514".to_string());
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen.last().map(String::as_str), Some("model fallback"));
        assert!(queued_events_named("tengu_api_error").is_empty());
    }

    /// Runs `replies` for a Claude.ai subscriber (an OAuth token, no external
    /// auth token, which would rule the subscription out), from a fresh quota
    /// state, and names what reached the caller.
    async fn run_retry_pipeline_as_subscriber(
        replies: Vec<StubReply>,
        options: &Options,
    ) -> Vec<String> {
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(replies).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let _no_auth_token = EnvVarGuard::unset("ANTHROPIC_AUTH_TOKEN");
        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-quota-test");
        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        assert!(crate::utils::auth::is_claude_ai_subscriber());
        crate::services::claude_ai_limits::reset_for_test();

        let mut rx = stub.open(options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);
        seen
    }

    /// CC `withRetry.ts:765-769`: a subscriber's 429 is not retried, and
    /// `claude.ts:2764-2766`: the quota state takes the 429 the request ended
    /// with, in the outer catch.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_subscriber_s_429_ends_the_request_and_moves_the_quota_state_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let seen = run_retry_pipeline_as_subscriber(vec![StubReply::RateLimited], &options).await;

        assert_eq!(seen, ["error"]);
        assert_eq!(
            crate::services::claude_ai_limits::current_limits().status,
            crate::services::claude_ai_limits::QuotaStatus::Rejected
        );
        let errors = queued_events_named("tengu_api_error");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["status"], "429");
        crate::services::claude_ai_limits::reset_for_test();
    }

    /// CC `claude.ts:2394-2401`: a finished stream's headers update the quota
    /// state.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_finished_stream_s_headers_move_the_quota_state_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let seen =
            run_retry_pipeline_as_subscriber(vec![StubReply::RejectedMessage], &options).await;

        assert_eq!(seen, ["assistant"]);
        assert_eq!(
            crate::services::claude_ai_limits::current_limits().status,
            crate::services::claude_ai_limits::QuotaStatus::Rejected
        );
        crate::services::claude_ai_limits::reset_for_test();
    }

    /// CC `executeNonStreamingRequest` (`claude.ts:818-917`) never reads the
    /// quota headers: a fallback's response leaves the state alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fallback_s_headers_leave_the_quota_state_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );

        let seen = run_retry_pipeline_as_subscriber(
            vec![StubReply::NotFound, StubReply::RejectedJsonMessage],
            &options,
        )
        .await;

        assert_eq!(seen, ["streaming fallback", "assistant"]);
        assert_ne!(
            crate::services::claude_ai_limits::current_limits().status,
            crate::services::claude_ai_limits::QuotaStatus::Rejected
        );
        crate::services::claude_ai_limits::reset_for_test();
    }

    /// CC `claude.ts:2350-2363`: a stream with `message_start` but no
    /// completed block and no stop reason did not finish; it falls back to
    /// non-streaming, which is what gets priced and logged.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_empty_stream_falls_back_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub =
            RetryStub::start(vec![StubReply::EmptyMessage, StubReply::JsonMessage]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let cost_before = crate::bootstrap::state::get_total_cost_usd();

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["streaming fallback", "assistant"]);
        let no_events = queued_events_named("tengu_stream_no_events");
        assert_eq!(no_events.len(), 1);
        assert_eq!(no_events[0]["request_id"], "req_retry_stub");
        let successes = queued_events_named("tengu_api_success");
        assert_eq!(successes.len(), 1);
        assert_eq!(successes[0]["didFallBackToNonStreaming"], true);
        // The empty stream's `message_start` usage counted nothing; the
        // fallback's message is the cost.
        assert_eq!(
            crate::bootstrap::state::get_total_cost_usd() - cost_before,
            stub_message_cost()
        );
    }

    /// CC `claude.ts:2087-2100`: an input JSON delta for a block that is not
    /// a tool use throws, and the stream falls back to non-streaming
    /// (`:2505-2551`) — the kept `mcp_tool_use` is never yielded without
    /// its input.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delta_for_a_block_of_another_type_falls_back_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![
            StubReply::MismatchedDeltaMessage,
            StubReply::JsonMessage,
        ])
        .await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["streaming fallback", "assistant"]);
    }

    /// Each delta CC checks throws for a block of another type, with CC's
    /// message (`claude.ts:2087-2160`); a citations delta and one CC has no
    /// arm for change nothing.
    #[test]
    fn a_delta_for_a_block_of_another_type_is_an_error_like_official() {
        let block = |value| serde_json::from_value(value).unwrap();
        let started = |value| ActiveClaudeStreamBlock::started(block(value));
        let mcp = serde_json::json!(
            {"type": "mcp_tool_use", "id": "mcptoolu_1", "name": "q", "server_name": "s", "input": {}}
        );
        let text = serde_json::json!({"type": "text", "text": ""});
        let thinking = serde_json::json!({"type": "thinking", "thinking": "", "signature": ""});
        for (start, delta, message) in [
            (
                mcp.clone(),
                serde_json::json!({"type": "input_json_delta", "partial_json": "{}"}),
                "Content block is not a input_json block",
            ),
            (
                text.clone(),
                serde_json::json!({"type": "input_json_delta", "partial_json": "{}"}),
                "Content block is not a input_json block",
            ),
            (
                mcp.clone(),
                serde_json::json!({"type": "text_delta", "text": "x"}),
                "Content block is not a text block",
            ),
            (
                thinking.clone(),
                serde_json::json!({"type": "text_delta", "text": "x"}),
                "Content block is not a text block",
            ),
            (
                text.clone(),
                serde_json::json!({"type": "thinking_delta", "thinking": "x"}),
                "Content block is not a thinking block",
            ),
            (
                mcp.clone(),
                serde_json::json!({"type": "signature_delta", "signature": "s"}),
                "Content block is not a thinking block",
            ),
        ] {
            let error = started(start.clone())
                .push_delta(sdk_delta(delta.clone()))
                .unwrap_err();
            assert_eq!(error.to_string(), message, "{start} {delta}");
        }

        let mut kept = started(mcp.clone());
        for delta in [
            serde_json::json!({"type": "citations_delta", "citation": {"type": "char_location"}}),
            serde_json::json!({"type": "compaction_delta", "content": "x"}),
            serde_json::json!({"type": "brand_new_delta", "x": 1}),
        ] {
            kept.push_delta(sdk_delta(delta)).unwrap();
        }
        assert_eq!(kept.into_item(), Some(ClaudeStreamItem::Raw(mcp)));
    }

    /// CC `claude.ts:1983`, `modelCost.ts:147-152`: the stream's raw usage is
    /// priced, so Opus 4.6's `speed: "fast"` selects `COST_TIER_30_150`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fast_stream_is_priced_at_the_fast_tier_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::FastMessage]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);
        let _fast = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_FAST_MODE");
        let cost_before = crate::bootstrap::state::get_total_cost_usd();

        let options = Options::new(
            "claude-opus-4-6".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["assistant"]);
        let fast_cost = (1.0 / 1_000_000.0) * 30.0
            + (1.0 / 1_000_000.0) * 150.0
            + (0.0 / 1_000_000.0) * 3.0
            + (0.0 / 1_000_000.0) * 37.5
            + 0.0 * 0.01;
        assert_eq!(
            crate::bootstrap::state::get_total_cost_usd() - cost_before,
            fast_cost
        );
    }

    /// CC `claude.ts:1982`, `:2302`: `ttftMs` is measured from the attempt's
    /// start and rides on the `message_start` event alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_time_to_first_token_rides_on_message_start_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::Message]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let mut rx = stub.open(&options).await;
        let mut carried = Vec::new();
        while let Some(item) = rx.recv().await {
            if let QueryModelStreamItem::Stream(StreamEvent::ApiEvent { event, ttft_ms }) = item {
                carried.push((
                    event["type"].as_str().unwrap_or_default().to_string(),
                    ttft_ms,
                ));
            }
        }
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        let with_ttft = carried
            .iter()
            .filter(|(_, ttft)| ttft.is_some())
            .map(|(kind, _)| kind.as_str())
            .collect::<Vec<_>>();
        assert_eq!(with_ttft, ["message_start"]);
        assert!(carried.len() > 1);
        let successes = queued_events_named("tengu_api_success");
        assert_eq!(
            successes[0]["ttftMs"],
            serde_json::json!(carried[0].1.unwrap())
        );
    }

    /// CC `withRetry` throws `FallbackTriggeredError` on the third consecutive
    /// 529 when a fallback model is set, and `claude.ts:2603-2605` rethrows it
    /// to `query.ts` for the model switch: it reaches the caller in the same
    /// stream, after the retry messages that preceded it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_529s_while_opening_hand_the_model_switch_to_the_query_like_official() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-retry-pipeline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        let mut stub = RetryStub::start(vec![StubReply::Overloaded; 3]).await;
        let _guards = retry_stub_env(&stub.base_url, &config_dir, None);

        let mut options = Options::new(
            "claude-opus-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.fallback_model = Some("claude-sonnet-4-20250514".to_string());
        let mut rx = stub.open(&options).await;
        let seen = read_retry_pipeline(&stub, &mut rx).await;
        drop(stub);
        let _ = std::fs::remove_dir_all(&config_dir);
        crate::utils::config::set_test_global_config(None);

        assert_eq!(seen, ["retry 1", "retry 2", "model fallback"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn non_streaming_oauth_refusal_precedes_request_plan_construction() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config_dir = std::env::temp_dir().join(format!(
            "cometix-non-streaming-oauth-order-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join(get_storage_file_name()),
            serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "expired-access-token",
                    "refreshToken": "refresh-token",
                    "expiresAt": 1,
                    "scopes": ["user:inference"]
                }
            })
            .to_string(),
        )
        .unwrap();
        let _guards = [
            EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_dir),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::set("CLAUDE_CODE_MAX_RETRIES", "0"),
        ];
        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));

        let plan_calls = std::sync::atomic::AtomicUsize::new(0);
        let request_options_calls = std::sync::atomic::AtomicUsize::new(0);
        let result = execute_non_streaming_request_with_initial_consecutive_529_errors(
            "claude-sonnet-4-20250514",
            "repl_main_thread",
            None,
            &ThinkingConfig::Disabled,
            None,
            || {
                plan_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!({
                    "max_tokens": 1024,
                    "messages": [{"role": "user", "content": "must not build"}]
                }))
            },
            |_| {},
            None,
            None,
            Some("repl_main_thread"),
            || {
                request_options_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(anthropic_sdk::RequestOptions::default())
            },
            None,
            None,
        )
        .await;

        assert!(
            result
                .expect_err("selected OAuth must hit the closed credential outlet")
                .to_string()
                .contains(
                    crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE
                )
        );
        assert_eq!(plan_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            request_options_calls.load(std::sync::atomic::Ordering::SeqCst),
            0
        );

        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(config_dir);
    }

    #[test]
    fn build_non_streaming_request_body_caps_tokens_and_sets_stream_false() {
        let body = build_non_streaming_request_body(
            "claude-sonnet-4-20250514",
            || {
                Ok(serde_json::json!({
                    "max_tokens": 128000,
                    "thinking": { "type": "enabled", "budget_tokens": 100000 },
                    "messages": [{ "role": "user", "content": "hello" }],
                    "model": "ignored-model"
                }))
            },
            None,
        )
        .expect("non-streaming body builds");

        assert_eq!(body["model"], serde_json::json!("claude-sonnet-4-20250514"));
        assert_eq!(body["stream"], serde_json::json!(false));
        assert_eq!(
            body["max_tokens"],
            serde_json::json!(MAX_NON_STREAMING_TOKENS)
        );
        assert_eq!(
            body["thinking"]["budget_tokens"],
            serde_json::json!(MAX_NON_STREAMING_TOKENS as i64 - 1)
        );
        assert_eq!(body["messages"][0]["content"], serde_json::json!("hello"));
    }

    #[test]
    fn non_streaming_retry_context_updates_model_and_max_tokens_like_official() {
        let mut body = serde_json::json!({
            "max_tokens": 8000,
            "thinking": { "type": "enabled", "budget_tokens": 7000 },
            "messages": [{ "role": "user", "content": "hello" }],
            "model": "primary-model",
            "stream": false
        });
        let retry_context = crate::services::api::with_retry::RetryContext {
            model: "fallback-model".to_string(),
            thinking_config: ThinkingConfig::Enabled {
                budget_tokens: Some(5000),
            },
            fast_mode: None,
            max_tokens_override: Some(3000),
        };

        apply_retry_context_to_non_streaming_body(&mut body, &retry_context);

        assert_eq!(body["model"], serde_json::json!("fallback-model"));
        assert_eq!(body["max_tokens"], serde_json::json!(3000));
        assert_eq!(body["thinking"]["budget_tokens"], serde_json::json!(2999));
        assert_eq!(body["stream"], serde_json::json!(false));
    }

    #[test]
    fn sdk_api_error_mapping_preserves_retry_status_headers_and_body() {
        let mut headers = std::collections::HashMap::new();
        headers.insert("retry-after".to_string(), "1".to_string());
        let error = anthropic_sdk::ApiError::generate(
            Some(529),
            Some(serde_json::json!({"type": "overloaded_error", "message": "busy"})),
            None,
            Some(headers),
        );

        match sdk_api_error_to_retryable(error) {
            crate::services::api::with_retry::RetryableError::Api(api) => {
                assert_eq!(api.status, Some(529));
                assert_eq!(api.header("retry-after"), Some("1"));
                assert!(
                    api.body
                        .as_ref()
                        .is_some_and(|body| body["type"] == serde_json::json!("overloaded_error"))
                );
            }
            other => panic!("expected API retryable error, got {other}"),
        }
    }

    #[test]
    fn retry_query_source_maps_official_foreground_sources() {
        assert_eq!(
            retry_query_source_from_api_source("repl_main_thread"),
            crate::constants::query_source::RetryQuerySource::ReplMainThread
        );
        assert_eq!(
            retry_query_source_from_api_source("compact"),
            crate::constants::query_source::RetryQuerySource::Compact
        );
        assert_eq!(
            retry_query_source_from_api_source("background_title"),
            crate::constants::query_source::RetryQuerySource::Other("background_title".to_string())
        );
        // CC `withRetry.ts:68-70` spells these with COLONS, matching
        // `promptCategory.ts`'s output. They used to be spelled
        // `agent_custom`/`agent_default`/`agent_builtin` here, which no
        // `as_api_source()` string could ever produce.
        for (source, expected) in [
            (
                "agent:custom",
                crate::constants::query_source::RetryQuerySource::AgentCustom,
            ),
            (
                "agent:default",
                crate::constants::query_source::RetryQuerySource::AgentDefault,
            ),
            (
                "agent:builtin",
                crate::constants::query_source::RetryQuerySource::AgentBuiltin,
            ),
        ] {
            assert_eq!(retry_query_source_from_api_source(source), expected);
        }
        // The producer side of the same two strings, so a rename on either side
        // fails here rather than silently dropping agent turns out of the
        // foreground retry set.
        assert_eq!(
            crate::constants::query_source::QuerySource::AgentCustom.as_api_source(),
            "agent:custom"
        );
        assert_eq!(
            crate::constants::query_source::QuerySource::AgentDefault.as_api_source(),
            "agent:default"
        );
        // `FOREGROUND_529_RETRY_SOURCES.has(querySource)` is an EXACT lookup in
        // CC, so a real `agent:builtin:<agentType>` misses the `'agent:builtin'`
        // entry and falls through to the no-retry bucket. Pinned because it
        // looks like a mapping bug and is not one.
        assert_eq!(
            retry_query_source_from_api_source(
                crate::constants::query_source::QuerySource::agent_builtin("fork").as_api_source()
            ),
            crate::constants::query_source::RetryQuerySource::Other(
                "agent:builtin:fork".to_string()
            )
        );
    }

    #[test]
    fn streaming_retry_context_updates_attempt_options_like_official() {
        let base = Options::new("primary-model".to_string(), "repl_main_thread".to_string());
        let retry_context = crate::services::api::with_retry::RetryContext {
            model: "fallback-model".to_string(),
            thinking_config: ThinkingConfig::Disabled,
            fast_mode: None,
            max_tokens_override: Some(4096),
        };

        let attempt = streaming_attempt_options_from_retry_context(&base, &retry_context);

        assert_eq!(attempt.model, "fallback-model");
        assert_eq!(attempt.max_output_tokens_override, Some(4096));
        assert_eq!(attempt.query_source, "repl_main_thread");
    }

    #[test]
    fn retry_heartbeat_is_the_system_message_with_retry_yields() {
        // CC `claude.ts:1848-1856` re-yields `withRetry`'s yielded value
        // unchanged; there is no conversion between the factory
        // (utils/messages.ts:4585-4603) and the generator union component.
        let heartbeat = crate::utils::messages::create_system_api_error_message(
            "overloaded".to_string(),
            500,
            1,
            10,
        );

        let item = QueryModelStreamItem::SystemApiError(heartbeat);

        match item {
            QueryModelStreamItem::SystemApiError(
                crate::types::message::SystemMessage::ApiError {
                    error,
                    retry_in_ms,
                    retry_attempt,
                    max_retries,
                    ..
                },
            ) => {
                assert_eq!(error, "overloaded");
                assert_eq!(retry_in_ms, 500);
                assert_eq!(retry_attempt, 1);
                assert_eq!(max_retries, 10);
            }
            other => panic!("expected SystemApiError(ApiError), got {other:?}"),
        }
    }

    /// The fallback response is the beta message (`claude.ts:841`): a
    /// beta-only stop reason or block parses, where the non-beta type failed
    /// the whole fallback, the beta-only block is kept as it came, and a
    /// whole thinking block keeps its text and signature.
    #[test]
    fn non_streaming_fallback_reads_the_beta_message_like_official() {
        let response = serde_json::json!({
            "id": "msg_beta",
            "type": "message",
            "role": "assistant",
            "model": "claude-fallback",
            "content": [
                { "type": "thinking", "thinking": "weighing", "signature": "sig_w" },
                { "type": "compaction", "content": "earlier turns" },
                { "type": "text", "text": "cut" }
            ],
            "stop_reason": "model_context_window_exceeded",
            "stop_sequence": null,
            "usage": { "input_tokens": 10, "output_tokens": 20 }
        });

        let assistant =
            sdk_message_response_to_assistant_message(response, &[], None, None).unwrap();

        assert_eq!(
            assistant.stop_reason,
            Some(crate::types::message::StopReason::ModelContextWindowExceeded)
        );
        assert_eq!(
            assistant
                .content
                .iter()
                .filter(|block| {
                    !matches!(
                        block,
                        crate::types::message::AssistantContent::MessageIdentity(_)
                    )
                })
                .cloned()
                .collect::<Vec<_>>(),
            vec![
                crate::types::message::AssistantContent::Thinking(
                    crate::types::message::ThinkingBlockParam::new("weighing", "sig_w"),
                ),
                crate::types::message::AssistantContent::Raw(serde_json::json!(
                    { "type": "compaction", "content": "earlier turns" }
                )),
                crate::types::message::AssistantContent::Text("cut".to_string().into()),
            ]
        );
    }

    /// CC `claude.ts:1995-2049`: a started block's streamed fields begin
    /// empty, whatever `content_block_start` carried.
    #[test]
    fn a_started_block_begins_empty_like_official() {
        let block = |value| serde_json::from_value(value).unwrap();
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "text", "text": "repeated in a delta"}
            ))),
            ActiveClaudeStreamBlock::Text(text) if text.is_empty()
        ));
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "a"}}
            ))),
            ActiveClaudeStreamBlock::ToolUse { input_json, .. } if input_json.is_empty()
        ));
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {"query": "q"}}
            ))),
            ActiveClaudeStreamBlock::ToolUse { name, input_json, is_server: true, .. }
                if name == "web_search" && input_json.is_empty()
        ));
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "thinking", "thinking": "x", "signature": "y"}
            ))),
            ActiveClaudeStreamBlock::Thinking(block)
                if block.thinking.is_empty() && block.signature().is_empty()
        ));
        // The `default` arm keeps the block as it came.
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "redacted_thinking", "data": "opaque"}
            ))),
            ActiveClaudeStreamBlock::RedactedThinking(data) if data == "opaque"
        ));
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!(
                {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []}
            ))),
            ActiveClaudeStreamBlock::WebSearchToolResult { tool_use_id, content }
                if tool_use_id == "srvtoolu_1" && content == serde_json::json!([])
        ));
        // A beta block with no typed assistant content stays as it came and is
        // yielded as it came (`claude.ts:2041-2048`, `:2171-2211`).
        let raw = ActiveClaudeStreamBlock::started(block(serde_json::json!(
            {"type": "container_upload", "file_id": "file_1"}
        )));
        assert!(
            matches!(&raw, ActiveClaudeStreamBlock::Raw(value) if value["file_id"] == "file_1")
        );
        assert_eq!(
            raw.into_item(),
            Some(ClaudeStreamItem::Raw(serde_json::json!(
                {"type": "container_upload", "file_id": "file_1"}
            )))
        );
    }

    /// CC `claude.ts:2041-2048` keeps the block as it came: the SDK's types
    /// hold the keys they do not declare, so a kept block, and a kept
    /// content, has a key a newer API adds.
    #[test]
    fn a_kept_block_has_the_keys_its_type_does_not_declare() {
        let block = |value| serde_json::from_value(value).unwrap();
        for kept in [
            serde_json::json!(
                {"type": "container_upload", "file_id": "file_1", "new_key": {"n": 1}}
            ),
            serde_json::json!({
                "type": "mcp_tool_use", "id": "mcptoolu_1", "name": "read",
                "server_name": "fs", "input": {"path": "a"}, "new_key": [1]
            }),
        ] {
            assert!(
                matches!(
                    ActiveClaudeStreamBlock::started(block(kept.clone())),
                    ActiveClaudeStreamBlock::Raw(ref value) if *value == kept
                ),
                "{kept}"
            );
        }
        let result = serde_json::json!({
            "type": "web_search_result", "url": "https://a.example", "title": "A",
            "encrypted_content": "enc", "page_age": "1 day", "new_key": "kept"
        });
        assert!(matches!(
            ActiveClaudeStreamBlock::started(block(serde_json::json!({
                "type": "web_search_tool_result", "tool_use_id": "srvtoolu_1",
                "content": [result.clone()]
            }))),
            ActiveClaudeStreamBlock::WebSearchToolResult { content, .. }
                if content == serde_json::json!([result])
        ));
    }

    /// A thinking block keeps the keys it came with. Streamed, it is
    /// `{...start, thinking: '', signature: ''}` and its deltas
    /// (`claude.ts:2030-2037`, `:2127-2162`); whole, from a non-streaming
    /// response, it is as it came (`normalizeContentFromAPI`'s `default`),
    /// its `signature` `null` or left out too; either goes back to the API
    /// as it is held (`claude.ts:656-666`).
    #[test]
    fn a_thinking_block_keeps_the_keys_it_came_with_like_official() {
        let as_written = |content: &crate::types::message::AssistantContent| match content {
            crate::types::message::AssistantContent::Thinking(block) => {
                serde_json::to_string(&block.to_block()).unwrap()
            }
            other => panic!("{other:?}"),
        };
        let mut streamed = ActiveClaudeStreamBlock::started(sdk_block(serde_json::json!(
            {"type": "thinking", "thinking": "x", "signature": "y", "k": 1}
        )));
        streamed
            .push_delta(sdk_delta(
                serde_json::json!({"type": "thinking_delta", "thinking": "a"}),
            ))
            .unwrap();
        streamed
            .push_delta(sdk_delta(
                serde_json::json!({"type": "signature_delta", "signature": "sig"}),
            ))
            .unwrap();
        let streamed =
            claude_stream_item_to_assistant_content(streamed.into_item().unwrap()).unwrap();
        assert_eq!(
            as_written(&streamed),
            r#"{"type":"thinking","thinking":"a","signature":"sig","k":1}"#
        );
        // A start block without a signature gets it last, as the spread's
        // added key.
        let mut unsigned = ActiveClaudeStreamBlock::started(sdk_block(serde_json::json!(
            {"type": "thinking", "thinking": "", "k": 1}
        )));
        unsigned
            .push_delta(sdk_delta(
                serde_json::json!({"type": "signature_delta", "signature": "sig"}),
            ))
            .unwrap();
        let unsigned =
            claude_stream_item_to_assistant_content(unsigned.into_item().unwrap()).unwrap();
        assert_eq!(
            as_written(&unsigned),
            r#"{"type":"thinking","thinking":"","k":1,"signature":"sig"}"#
        );

        let whole = [
            r#"{"type":"thinking","thinking":"t","signature":null,"k":1}"#,
            r#"{"type":"thinking","thinking":"u"}"#,
        ];
        let response = serde_json::json!({
            "id": "msg_whole", "type": "message", "role": "assistant",
            "model": "claude-fallback",
            "content": whole
                .iter()
                .map(|raw| serde_json::from_str::<serde_json::Value>(raw).unwrap())
                .chain([serde_json::json!({"type": "text", "text": "done"})])
                .collect::<Vec<_>>(),
            "stop_reason": "end_turn", "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}
        });
        let assistant =
            sdk_message_response_to_assistant_message(response, &[], None, None).unwrap();
        assert_eq!(as_written(&assistant.content[0]), whole[0]);
        assert_eq!(as_written(&assistant.content[1]), whole[1]);

        let messages = vec![
            Message::Assistant(assistant),
            Message::User(crate::utils::messages::create_user_message(
                "next".to_string(),
            )),
        ];
        let options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        let body = build_sdk_message_create_params(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .unwrap();
        let sent = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "assistant")
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter(|block| block["type"] == "thinking")
            .map(|block| serde_json::to_string(block).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(sent, whole, "{body:#}");
    }

    /// CC `claude.ts:2171-2211`: a stopped thinking block is yielded with
    /// whatever it holds — a signature and no text included.
    #[test]
    fn a_thinking_block_with_only_a_signature_is_yielded_like_official() {
        let mut block = ActiveClaudeStreamBlock::started(
            serde_json::from_value(serde_json::json!(
                {"type": "thinking", "thinking": "", "signature": ""}
            ))
            .unwrap(),
        );
        block
            .push_delta(
                serde_json::from_value(serde_json::json!(
                    {"type": "signature_delta", "signature": "sig_only"}
                ))
                .unwrap(),
            )
            .unwrap();
        assert!(matches!(
            block.into_item(),
            Some(ClaudeStreamItem::Thinking(block))
                if block.thinking.is_empty() && block.signature() == "sig_only"
        ));
        // The fallback's whole block too.
        let response = serde_json::json!({
            "id": "msg_sig",
            "type": "message",
            "role": "assistant",
            "model": "claude-fallback",
            "content": [{ "type": "thinking", "thinking": "", "signature": "sig_only" }],
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        });
        let assistant =
            sdk_message_response_to_assistant_message(response, &[], None, None).unwrap();
        assert!(matches!(
            &assistant.content[0],
            crate::types::message::AssistantContent::Thinking(block)
                if block.thinking.is_empty() && block.signature() == "sig_only"
        ));
    }

    #[test]
    fn non_streaming_fallback_response_maps_to_typed_assistant() {
        let response = serde_json::json!({
            "id": "msg_fallback",
            "_request_id": "req_fallback",
            "type": "message",
            "role": "assistant",
            "model": "claude-fallback",
            "content": [
                { "type": "text", "text": "done" },
                {
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "Read",
                    "input": { "file_path": "Cargo.toml" }
                }
            ],
            "stop_reason": "tool_use",
            "stop_sequence": null,
            "usage": {
                "input_tokens": 10,
                "output_tokens": 20,
                "cache_creation_input_tokens": 1,
                "cache_read_input_tokens": 2
            }
        });

        let assistant = sdk_message_response_to_assistant_message(
            response,
            &[],
            None,
            Some("req_stream".to_string()),
        )
        .unwrap();

        assert_eq!(assistant.model.as_deref(), Some("claude-fallback"));
        // CC `claude.ts:2580`: the failed stream's `streamRequestId`, not the
        // fallback response's own id.
        assert_eq!(assistant.request_id(), Some("req_stream"));
        assert_eq!(assistant.api_message_id(), Some("msg_fallback"));
        assert!(!assistant.uuid.is_empty());
        assert_eq!(
            assistant.stop_reason,
            Some(crate::types::message::StopReason::ToolUse)
        );
        assert!(matches!(
            &assistant.content[0],
            crate::types::message::AssistantContent::Text(text) if text == "done"
        ));
        assert!(matches!(
            &assistant.content[1],
            crate::types::message::AssistantContent::ToolUse(block)
                if block.id.0 == "toolu_1"
                    && block.name == "Read"
                    && block.input.get("file_path").and_then(|value| value.as_str()) == Some("Cargo.toml")
        ));
        let usage = assistant.usage.unwrap();
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 20);
        assert_eq!(usage.cache_creation_input_tokens, 1);
        assert_eq!(usage.cache_read_input_tokens, 2);
    }

    // -- get_max_output_tokens_for_model --

    #[test]
    fn get_max_output_tokens_default_for_sonnet() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_MAX_OUTPUT_TOKENS");
        crate::utils::process_env::remove("COMETIX_MAX_TOKENS_CAP");
        let result = get_max_output_tokens_for_model("claude-sonnet-4-20250514");
        assert_eq!(result, 32_000);
    }

    #[test]
    fn get_max_output_tokens_env_override() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::set("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "32000suffix");
        crate::utils::process_env::remove("COMETIX_MAX_TOKENS_CAP");
        let result = get_max_output_tokens_for_model("claude-sonnet-4-20250514");
        assert_eq!(result, 32_000);

        crate::utils::process_env::set("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "0");
        let result = get_max_output_tokens_for_model("claude-sonnet-4-20250514");
        assert_eq!(result, 32_000);
        crate::utils::process_env::remove("CLAUDE_CODE_MAX_OUTPUT_TOKENS");
    }

    // -- get_nonstreaming_fallback_timeout_ms --

    #[test]
    fn nonstreaming_timeout_default() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("API_TIMEOUT_MS");
        crate::utils::process_env::remove("CLAUDE_CODE_REMOTE");
        assert_eq!(get_nonstreaming_fallback_timeout_ms(), 300_000);
    }

    #[test]
    fn nonstreaming_timeout_remote() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("API_TIMEOUT_MS");
        crate::utils::process_env::set("CLAUDE_CODE_REMOTE", "1");
        assert_eq!(get_nonstreaming_fallback_timeout_ms(), 120_000);
        crate::utils::process_env::remove("CLAUDE_CODE_REMOTE");
    }

    #[test]
    fn nonstreaming_timeout_override() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _remote = EnvVarGuard::unset("CLAUDE_CODE_REMOTE");
        // `parseInt` takes the prefix; values CC would fail on (negative) or
        // time out on at once (above 2^31-1) take the default.
        for (value, expected) in [
            ("60000", 60_000),
            (" 45000ms", 45_000),
            ("-5", 300_000),
            ("2147483648", 300_000),
        ] {
            let _timeout = EnvVarGuard::set("API_TIMEOUT_MS", value);
            assert_eq!(
                get_nonstreaming_fallback_timeout_ms(),
                expected,
                "{value:?}"
            );
        }
    }

    // -- build_system_prompt_blocks --

    #[test]
    fn build_system_prompt_blocks_with_caching() {
        let prompt = vec![
            "You are a helpful assistant.".to_string(),
            "Follow these rules.".to_string(),
        ];
        let blocks = build_system_prompt_blocks(&prompt, true, false, None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            blocks[0].text,
            "You are a helpful assistant.\n\nFollow these rules."
        );
        assert!(blocks[0].cache_control.is_some());
        assert_eq!(
            blocks[0].cache_control.as_ref().unwrap().cache_type,
            "ephemeral"
        );
        assert!(blocks[0].cache_control.as_ref().unwrap().scope.is_none());
    }

    #[test]
    fn build_system_prompt_blocks_without_caching() {
        let prompt = vec!["Hello.".to_string()];
        let blocks = build_system_prompt_blocks(&prompt, false, false, None);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].cache_control.is_none());
    }

    #[test]
    fn build_system_prompt_blocks_splits_global_static_and_uncached_dynamic_boundary() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = pin_system_prompt_assembly_env();
        let prompt = vec![
            "static one".to_string(),
            "static two".to_string(),
            crate::constants::prompts::SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string(),
            "dynamic one".to_string(),
        ];

        let blocks = build_system_prompt_blocks(&prompt, true, false, None);

        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "static one\n\nstatic two");
        assert_eq!(blocks[1].text, "dynamic one");
        assert_eq!(
            blocks[0]
                .cache_control
                .as_ref()
                .and_then(|control| control.scope),
            Some(CacheScope::Global)
        );
        assert!(blocks[1].cache_control.is_none());
    }

    #[test]
    fn build_system_prompt_blocks_places_attribution_and_prefix_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        // `shouldUseGlobalCacheScope()` = firstParty && !DISABLE_EXPERIMENTAL_BETAS.
        let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        let _disable = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS");
        let header = "x-anthropic-billing-header: cc_version=0.0.0.abc; cc_entrypoint=cli;";
        let prefix = crate::constants::system::get_cli_sysprompt_prefix(false, false);
        let prompt = vec![
            header.to_string(),
            prefix.to_string(),
            "static".to_string(),
            crate::constants::prompts::SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string(),
            "dynamic".to_string(),
        ];

        // Global cache mode (`utils/api.ts:361-405`): header null, prefix null,
        // static global, dynamic null.
        let blocks = build_system_prompt_blocks(&prompt, true, false, None);
        assert_eq!(
            blocks
                .iter()
                .map(|block| block.text.as_str())
                .collect::<Vec<_>>(),
            vec![header, prefix, "static", "dynamic"]
        );
        assert!(blocks[0].cache_control.is_none());
        assert!(blocks[1].cache_control.is_none());
        assert_eq!(
            blocks[2].cache_control.as_ref().and_then(|c| c.scope),
            Some(CacheScope::Global)
        );
        assert!(blocks[3].cache_control.is_none());

        // Tool-based cache (`utils/api.ts:326-359`): header null, prefix org,
        // rest org; boundary dropped.
        let blocks = build_system_prompt_blocks(&prompt, true, true, None);
        assert_eq!(
            blocks
                .iter()
                .map(|block| block.text.as_str())
                .collect::<Vec<_>>(),
            vec![header, prefix, "static\n\ndynamic"]
        );
        assert!(blocks[0].cache_control.is_none());
        assert!(
            blocks[1]
                .cache_control
                .as_ref()
                .is_some_and(|c| c.scope.is_none())
        );
        assert!(
            blocks[2]
                .cache_control
                .as_ref()
                .is_some_and(|c| c.scope.is_none())
        );

        // Default mode (`utils/api.ts:411-433`): same shape, boundary text kept
        // inside the joined rest because nothing strips it here in CC either.
        let _disable_betas = EnvVarGuard::set("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS", "1");
        let blocks = build_system_prompt_blocks(&prompt, true, false, None);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].text, header);
        assert!(blocks[0].cache_control.is_none());
        assert_eq!(blocks[1].text, prefix);
        assert!(
            blocks[1]
                .cache_control
                .as_ref()
                .is_some_and(|c| c.scope.is_none())
        );
        assert!(blocks[2].text.starts_with("static\n\n"));
        assert!(blocks[2].text.ends_with("\n\ndynamic"));
    }

    #[test]
    fn build_system_prompt_blocks_skips_global_boundary_when_tool_cache_owns_system_prompt() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = pin_system_prompt_assembly_env();
        let prompt = vec![
            "static".to_string(),
            crate::constants::prompts::SYSTEM_PROMPT_DYNAMIC_BOUNDARY.to_string(),
            "dynamic".to_string(),
        ];

        let blocks = build_system_prompt_blocks(&prompt, true, true, None);

        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "static\n\ndynamic");
        assert!(blocks[0].cache_control.is_some());
        assert!(blocks[0].cache_control.as_ref().unwrap().scope.is_none());
    }

    // -- strip_excess_media_items --

    #[test]
    fn strip_excess_media_items_strips_oldest_typed_user_images() {
        let messages = vec![
            (Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    crate::types::message::UserContent::Image {
                        media_type: "image/png".to_string(),
                        data: "old".to_string(),
                    },
                    crate::types::message::UserContent::Text("first".to_string().into()),
                ],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta: None,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            }),),
            (Message::User(crate::types::message::UserMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![
                    crate::types::message::UserContent::Image {
                        media_type: "image/png".to_string(),
                        data: "recent".to_string(),
                    },
                    crate::types::message::UserContent::Text("second".to_string().into()),
                ],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta: None,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            }),),
        ];

        let stripped = strip_excess_media_items(&messages, 1);

        let Message::User(first) = &stripped[0] else {
            panic!("expected first user message");
        };
        assert_eq!(first.content.len(), 1);
        assert!(matches!(
            &first.content[0],
            crate::types::message::UserContent::Text(text) if text == "first"
        ));
        let Message::User(second) = &stripped[1] else {
            panic!("expected second user message");
        };
        assert!(second.content.iter().any(|content| matches!(
            content,
            crate::types::message::UserContent::Image { data, .. } if data == "recent"
        )));
    }

    // -- strip_excess_media_items_typed --

    #[test]
    fn strip_excess_media_no_strip_when_under_limit() {
        let messages = vec![MessageParam {
            role: "user".to_string(),
            content: MessageContent::Blocks(vec![
                serde_json::json!({"type": "image", "source": {"type": "base64"}}),
                serde_json::json!({"type": "text", "text": "describe this"}),
            ]),
        }];
        let result = strip_excess_media_items_typed(messages, 5);
        assert_eq!(result.len(), 1);
        if let MessageContent::Blocks(blocks) = &result[0].content {
            assert_eq!(blocks.len(), 2); // Nothing stripped
        }
    }

    #[test]
    fn strip_excess_media_strips_oldest() {
        let messages = vec![
            MessageParam {
                role: "user".to_string(),
                content: MessageContent::Blocks(vec![
                    serde_json::json!({"type": "image", "source": {"type": "base64"}}),
                    serde_json::json!({"type": "text", "text": "first image"}),
                ]),
            },
            MessageParam {
                role: "user".to_string(),
                content: MessageContent::Blocks(vec![
                    serde_json::json!({"type": "image", "source": {"type": "base64"}}),
                    serde_json::json!({"type": "text", "text": "second image"}),
                ]),
            },
        ];
        let result = strip_excess_media_items_typed(messages, 1);
        // First image should be stripped, second preserved
        if let MessageContent::Blocks(blocks) = &result[0].content {
            assert_eq!(blocks.len(), 1); // Image removed, text kept
            assert_eq!(blocks[0].get("type").unwrap(), "text");
        }
        if let MessageContent::Blocks(blocks) = &result[1].content {
            assert_eq!(blocks.len(), 2); // Both kept
        }
    }

    // -- get_api_metadata --

    #[test]
    fn get_api_metadata_returns_valid_json_user_id() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_METADATA");
        let meta = get_api_metadata();
        let parsed: serde_json::Value =
            serde_json::from_str(&meta.user_id).expect("user_id should be valid JSON");
        assert!(parsed.get("device_id").is_some());
    }

    #[test]
    fn get_api_metadata_device_id_matches_official_persisted_user_id() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_METADATA");
        let mut config = crate::utils::config::GlobalConfig::default();
        config.user_id = Some("0123456789abcdef0123456789abcdef".to_string());
        let previous = crate::utils::config::replace_test_global_config(Some(config));

        let first: serde_json::Value =
            serde_json::from_str(&get_api_metadata().user_id).expect("valid JSON");
        let second: serde_json::Value =
            serde_json::from_str(&get_api_metadata().user_id).expect("valid JSON");

        crate::utils::config::replace_test_global_config(previous);
        // CC `claude.ts:521` `device_id: getOrCreateUserID()` — stable across
        // requests within a session, sourced from the persisted global config.
        assert_eq!(
            first["device_id"],
            serde_json::json!("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(first["device_id"], second["device_id"]);
        // CC `claude.ts:523` `account_uuid: getOauthAccountInfo()?.accountUuid ?? ''`.
        assert!(first["account_uuid"].is_string());
        assert!(first.get("session_id").is_some());
    }

    #[test]
    fn get_api_metadata_mints_one_device_id_and_reuses_it() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EXTRA_METADATA");
        let previous = crate::utils::config::replace_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        let first: serde_json::Value =
            serde_json::from_str(&get_api_metadata().user_id).expect("valid JSON");
        let second: serde_json::Value =
            serde_json::from_str(&get_api_metadata().user_id).expect("valid JSON");
        crate::utils::config::replace_test_global_config(previous);
        let device_id = first["device_id"].as_str().expect("device_id");
        assert_eq!(device_id.len(), 64);
        assert_eq!(first["device_id"], second["device_id"]);
        assert_eq!(first["account_uuid"], serde_json::json!(""));
    }

    // -- stream idle / stall watchdog helpers --

    #[test]
    fn stream_idle_timeout_defaults_to_90s_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _unset = EnvVarGuard::unset("CLAUDE_STREAM_IDLE_TIMEOUT_MS");
        assert_eq!(stream_idle_timeout_ms(), 90_000);
        for (value, expected) in [
            ("45000", 45_000),
            ("0", 90_000),
            ("not-a-number", 90_000),
            ("\u{feff}45000ms", 45_000),
            ("-5", 90_000),
        ] {
            let _idle = EnvVarGuard::set("CLAUDE_STREAM_IDLE_TIMEOUT_MS", value);
            assert_eq!(stream_idle_timeout_ms(), expected, "{value:?}");
        }
    }

    #[test]
    fn stream_watchdog_gated_by_claude_enable_stream_watchdog() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_ENABLE_STREAM_WATCHDOG");
        assert!(!stream_watchdog_enabled());
        crate::utils::process_env::set("CLAUDE_ENABLE_STREAM_WATCHDOG", "1");
        assert!(stream_watchdog_enabled());
        crate::utils::process_env::remove("CLAUDE_ENABLE_STREAM_WATCHDOG");
    }

    #[test]
    fn stream_stall_threshold_matches_official_30s() {
        assert_eq!(STREAM_STALL_THRESHOLD_MS, 30_000);
    }

    #[test]
    fn build_sdk_message_request_options_copies_abort_signal_like_official_create_signal() {
        // Maps to CC `beta.messages.create(..., { signal })`.
        let (handle, signal) = anthropic_sdk::AbortSignal::pair();
        let mut options = Options::new(
            "claude-sonnet-4-20250514".to_string(),
            "repl_main_thread".to_string(),
        );
        options.abort_signal = Some(signal);
        let request_options = build_sdk_message_request_options(
            &[],
            &ThinkingConfig::Disabled,
            &options,
            &sdk_request_beta_capture_for_testing(&[], &options),
            None,
            anthropic_sdk::RequestOptions::default(),
        )
        .expect("request options");
        assert!(request_options.signal.is_some());
        assert!(!request_options.signal.as_ref().unwrap().is_aborted());
        handle.abort();
        assert!(request_options.signal.as_ref().unwrap().is_aborted());
        assert!(
            options
                .abort_signal
                .as_ref()
                .is_some_and(anthropic_sdk::AbortSignal::is_aborted)
        );
    }

    #[test]
    fn init_request_matches_official_expanded_prompt_and_reminder_seams() {
        use crate::types::message::{AttachmentMessage, UserContent};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = crate::utils::config::replace_test_global_config(Some(Default::default()));
        let metadata =
            "<command-message>init</command-message>\n<command-name>/init</command-name>";
        let prompt = crate::commands::init::get_prompt_for_command();
        let mut expanded = crate::utils::messages::create_user_message(prompt.into());
        expanded.content = vec![UserContent::MetaText(prompt.into())];
        let messages = vec![
            Message::User(crate::utils::messages::create_user_message(metadata.into())),
            Message::User(expanded),
            Message::Attachment(AttachmentMessage::new(
                serde_json::json!({"type":"skill_listing","content":"commit: Record changes","skillCount":1,"isInitial":true}),
            )),
        ];
        let mut options =
            Options::new("claude-sonnet-4-20250514".into(), "repl_main_thread".into());
        options.enable_prompt_caching = Some(false);
        let plan = build_sdk_message_create_plan(
            &messages,
            &Vec::new(),
            &ThinkingConfig::Disabled,
            &[],
            &options,
        )
        .unwrap();
        let payload =
            sdk_message_body_with_private_overrides(&plan.params, &plan.private_body_overrides)
                .unwrap();
        // CC messages.ts:1481-1529/2180/2411-2455, through the request plan
        // (including role repair), without any HTTP/model call.
        assert_eq!(
            payload["messages"],
            serde_json::json!([{"role":"user","content":[
                {"type":"text","text":"<system-reminder>\nThe following skills are available for use with the Skill tool:\n\ncommit: Record changes\n</system-reminder>\n"},
                {"type":"text","text":format!("{metadata}\n")},
                {"type":"text","text":prompt}
            ]}])
        );
        crate::utils::config::replace_test_global_config(previous);
    }
}

#[cfg(test)]
mod raw_image_tests {
    use super::*;
    use crate::types::message::{ToolResultContentBlock, UserContent};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn raw_image_api_projection_matches_official_url_cache_control_and_no_mutation() {
        let image = serde_json::json!({"type":"image","source":{"type":"url","url":"https://example.test/image.png"},"cache_control":{"type":"ephemeral"}});
        let mut user = crate::utils::messages::create_user_message(String::new());
        user.content = vec![UserContent::from_image_block(image.clone(), true)];
        for add_cache in [false, true] {
            let param = user_message_to_message_param(&user, add_cache, false, None);
            assert_eq!(serde_json::to_value(&param).unwrap()["content"][0], image);
            let sdk = local_message_param_to_sdk(&param).unwrap();
            let sdk_value = serde_json::to_value(sdk).unwrap();
            assert_eq!(sdk_value["content"][0]["source"], image["source"]);
            assert_eq!(
                sdk_value["content"][0]["cache_control"],
                image["cache_control"]
            );
        }
        assert!(
            matches!(&user.content[0], UserContent::RawImage { block, is_meta: true } if block == &image)
        );
        let mut nested = crate::utils::messages::create_user_message(String::new());
        nested.content = vec![UserContent::ToolResult(crate::types::message::ToolResult {
            tool_use_id: crate::types::ids::ToolUseId("tool".to_string()),
            content: String::new(),
            is_error: false,
            content_blocks: vec![ToolResultContentBlock::RawImage(image.clone())],
            tool_use_result: None,
        })];
        let sdk =
            local_message_param_to_sdk(&user_message_to_message_param(&nested, false, false, None))
                .unwrap();
        assert_eq!(
            serde_json::to_value(sdk).unwrap()["content"][0]["content"][0]["source"],
            image["source"]
        );
    }

    /// CC `userMessageToMessageParam` (`claude.ts:588-631`) sends a user text
    /// block as it holds it: every key, in order, `[...content]` off the
    /// breakpoint; on it, `{..._}` keeps a block's own `cache_control` except
    /// the last one's, which the marker replaces in place when caching is on
    /// and leaves as it was when off.
    #[test]
    fn user_text_blocks_reach_the_api_as_held() {
        let first = r#"{"type":"text","text":"a","cache_control":{"type":"ephemeral","ttl":"5m"},"citations":null}"#;
        let last =
            r#"{"type":"text","text":"b","cache_control":{"type":"ephemeral","ttl":"5m"},"z":1}"#;
        let carrier = |block: &str| {
            let object: serde_json::Value = serde_json::from_str(block).unwrap();
            crate::types::message::TextBlockParam::with_block_keys(
                object["text"].as_str().unwrap().to_string(),
                object.as_object().unwrap(),
            )
        };
        let mut user = crate::utils::messages::create_user_message(String::new());
        user.content = vec![
            UserContent::MetaText(carrier(first)),
            UserContent::Text(carrier(last)),
        ];
        let marker = serde_json::to_string(&get_cache_control(None, None)).unwrap();
        let marked_last = format!(r#"{{"type":"text","text":"b","cache_control":{marker},"z":1}}"#);
        for (add_cache, caching, expected_last) in [
            (false, false, last.to_string()),
            (false, true, last.to_string()),
            (true, false, last.to_string()),
            (true, true, marked_last),
        ] {
            let value = serde_json::to_value(user_message_to_message_param(
                &user, add_cache, caching, None,
            ))
            .unwrap();
            let written = |index: usize| serde_json::to_string(&value["content"][index]).unwrap();
            assert_eq!(written(0), first, "add_cache {add_cache} caching {caching}");
            assert_eq!(
                written(1),
                expected_last,
                "add_cache {add_cache} caching {caching}"
            );
        }
        // The marker is on the request's copy: the message keeps its own.
        assert_eq!(user.content[1], UserContent::Text(carrier(last)));
    }

    /// CC `processTextPrompt.ts:89-94` keeps a user message's blocks as sent
    /// and `userMessageToMessageParam` spreads them into the request
    /// (`claude.ts:588-631`): a URL document and a `search_result` reach the
    /// API as they were — the last one with the cache marker when caching is
    /// on — and through the SDK's params unchanged.
    #[test]
    fn raw_blocks_reach_the_api_as_sent() {
        let document = serde_json::json!({"type": "document", "title": "Spec",
            "source": {"type": "url", "url": "https://example.test/spec.pdf"}});
        let search = serde_json::json!({"type": "search_result", "source": "https://example.test",
            "title": "Result", "content": [{"type": "text", "text": "found"}]});
        let mut user = crate::utils::messages::create_user_message(String::new());
        user.content = vec![
            UserContent::Text("read these".to_string().into()),
            UserContent::from_content_block(document.clone(), false),
            UserContent::from_content_block(search.clone(), false),
        ];
        for (add_cache, caching) in [(false, false), (true, false), (true, true)] {
            let param = user_message_to_message_param(&user, add_cache, caching, None);
            let value = serde_json::to_value(&param).unwrap();
            assert_eq!(value["content"][1], document);
            let mut last = value["content"][2].clone();
            assert_eq!(
                last.as_object_mut()
                    .unwrap()
                    .remove("cache_control")
                    .is_some(),
                caching
            );
            assert_eq!(last, search);
            let sdk = serde_json::to_value(local_message_param_to_sdk(&param).unwrap()).unwrap();
            assert_eq!(sdk["content"][1], document);
            assert_eq!(sdk["content"][2], value["content"][2]);
        }
    }

    #[test]
    fn raw_image_media_limit_matches_official_oldest_first_including_meta() {
        let mut old = crate::utils::messages::create_user_message("old".to_string());
        old.content.push(UserContent::RawImage { block: serde_json::json!({"type":"image","source":{"type":"url","url":"https://example.test/old"}}), is_meta: true });
        let mut recent = crate::utils::messages::create_user_message("recent".to_string());
        recent.content.push(UserContent::RawImage { block: serde_json::json!({"type":"image","source":{"type":"url","url":"https://example.test/recent"}}), is_meta: false });
        let messages =
            strip_excess_media_items(&[(Message::User(old),), (Message::User(recent),)], 1);
        assert_eq!(count_typed_message_media(&messages[0]), 0);
        assert_eq!(count_typed_message_media(&messages[1]), 1);
    }

    #[test]
    fn extra_body_and_metadata_match_official_json_owner_bom_and_cache() {
        // CC services/api/claude.ts:272–297,503–519, utils/json.ts:31–58.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _body = EnvVarGuard::set(
            "CLAUDE_CODE_EXTRA_BODY",
            "\u{feff}{\"custom_json_owner\":true}",
        );
        let _metadata = EnvVarGuard::set(
            "CLAUDE_CODE_EXTRA_METADATA",
            "\u{feff}{\"json_owner_metadata\":123}",
        );
        crate::utils::json::SAFE_PARSE_JSON_CACHE.clear();
        let mut body = get_extra_body_params(None);
        assert_eq!(
            body.get("custom_json_owner"),
            Some(&serde_json::json!(true))
        );
        body.insert("custom_json_owner".into(), serde_json::json!(false));
        assert_eq!(
            get_extra_body_params(None).get("custom_json_owner"),
            Some(&serde_json::json!(true))
        );
        let metadata: JsonValue = serde_json::from_str(&get_api_metadata().user_id).unwrap();
        assert_eq!(
            metadata.get("json_owner_metadata"),
            Some(&serde_json::json!(123))
        );
    }
}
