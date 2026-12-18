//! WebFetch tool metadata and UI.
//!
//! Maps to:
//! - CC `tools/WebFetchTool/WebFetchTool.ts`
//! - CC `tools/WebFetchTool/prompt.ts`
//! - CC `tools/WebFetchTool/UI.tsx`
//!
//! Execution lives in this module, dispatched from `services/tools/tool_execution.rs`.

pub mod preapproved;
pub mod prompt;
pub mod ui;
pub mod utils;

/// Maps to CC `WebFetchTool.inputSchema`.
/// Maps to: CC `WebFetchTool.ts:24-29` `inputSchema`.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod;
        zod::strict_object(vec![
            (
                "url",
                zod::string()
                    .url()
                    .describe("The URL to fetch content from"),
            ),
            (
                "prompt",
                zod::string().describe("The prompt to run on the fetched content"),
            ),
        ])
    })
}

/// Maps to: CC `WebFetchTool.ts:50-64`
/// `webFetchToolInputToPermissionRuleContent(input)`: `inputSchema.safeParse`,
/// then `new URL(url).hostname` of the parsed `url`. A failed parse or a throw
/// is CC's `` `input:${input.toString()}` `` — a plain object stringifies to
/// "[object Object]", and stored permission rules match on that exact text.
pub(crate) fn web_fetch_tool_input_to_permission_rule_content(input: &serde_json::Value) -> String {
    crate::utils::zod::safe_parse(input_schema(), input)
        .ok()
        .and_then(|parsed| {
            let url = ada_url::Url::parse(parsed.get("url")?.as_str()?, None).ok()?;
            Some(format!("domain:{}", url.hostname()))
        })
        .unwrap_or_else(|| format!("input:{}", crate::utils::zod::js_string(input)))
}

pub fn web_fetch_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: prompt::WEB_FETCH_TOOL_NAME.to_string(),
        description: prompt::tool_prompt().to_string(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// Maps to: CC `tools/WebFetchTool/WebFetchTool.ts:48` `export type Output =
/// z.infer<OutputSchema>` (schema at :32-45) — the single type the tool
/// yields from `call()`, records as the message's `toolUseResult`, and the
/// render path recovers via `outputSchema.safeParse` ([`ui::parse_output`] is
/// the Rust stand-in).
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub bytes: usize,
    pub code: i64,
    pub code_text: String,
    pub result: String,
    pub duration_ms: u64,
    pub url: String,
}

/// What `call` throws: toolExecution's catch answers with the message alone
/// (`toolExecution.ts:1691`).
fn web_fetch_error_output(message: impl Into<String>) -> crate::tool::ToolOutput {
    crate::tool::ToolOutput::Composed {
        content: message.into(),
        status: crate::types::message::ToolResultStatus::Error,
    }
}

fn web_fetch_redirect_output(
    url: &str,
    prompt: &str,
    redirect: utils::RedirectInfo,
    duration_ms: u64,
) -> Output {
    // Maps to CC `tools/WebFetchTool/WebFetchTool.ts` redirect branch in `call`.
    let result = utils::redirect_message(&redirect, prompt);
    Output {
        bytes: result.len(),
        code: i64::from(redirect.status_code),
        code_text: utils::redirect_code_text(redirect.status_code),
        result,
        duration_ms,
        url: url.to_string(),
    }
}

fn preapproved_markdown_direct_result(
    url: &str,
    content_type: &str,
    content: &str,
) -> Option<String> {
    // Maps to CC `WebFetchTool.call` preapproved text/markdown fast path
    // (`WebFetchTool.ts:264-268`): `content.length`, in UTF-16 code units,
    // which the UTF-8 length bounds.
    if utils::is_preapproved_url(url)
        && content_type.contains("text/markdown")
        && (content.len() < utils::MAX_MARKDOWN_LENGTH
            || content.encode_utf16().count() < utils::MAX_MARKDOWN_LENGTH)
    {
        Some(content.to_string())
    } else {
        None
    }
}

fn append_binary_content_note(
    result: &mut String,
    content_type: &str,
    persisted_path: Option<&str>,
    persisted_size: Option<usize>,
    bytes: usize,
) {
    // Maps to CC `WebFetchTool.call` persistedPath result suffix.
    if let Some(path) = persisted_path {
        let size = persisted_size.unwrap_or(bytes);
        result.push_str(&format!(
            "\n\n[Binary content ({content_type}, {}) also saved to {path}]",
            crate::utils::format::format_file_size(size as u64)
        ));
    }
}

/// Behavioral half of CC `WebFetchTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct WebFetchTool;

impl crate::tool::ToolCall for WebFetchTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "WebFetch"
    }

    /// Maps to: CC `WebFetchTool.ts:181-191` `async prompt(_options)` — a
    /// constant template (auth warning + DESCRIPTION) that deliberately
    /// IGNORES the options bag: CC's in-source comment explains that toggling
    /// the warning on ToolSearch availability flickered the description
    /// between SDK query() calls and busted the prompt cache twice per
    /// flicker. Same source the wire schema renders eagerly.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::tool_prompt().to_string()
    }

    /// Maps to: CC `WebFetchTool.isConcurrencySafe(...)` read-only default.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `WebFetchTool.isReadOnly()` (:98-100).
    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `WebFetchTool.searchHint` (:68).
    fn search_hint(&self) -> Option<&'static str> {
        Some("fetch and extract content from a URL")
    }

    /// Maps to: CC `WebFetchTool.ts:11,84` mounting `UI.tsx#getToolUseSummary`.
    fn get_tool_use_summary(&self, args: &serde_json::Value) -> Option<String> {
        crate::tools::web_fetch_tool::ui::get_tool_use_summary(Some(args))
    }

    /// Maps to: CC `WebFetchTool.ts:85-88` `getActivityDescription(input)`.
    fn get_activity_description(&self, args: &serde_json::Value) -> Option<String> {
        Some(
            match crate::tools::web_fetch_tool::ui::get_tool_use_summary(Some(args)) {
                Some(summary) if !summary.is_empty() => format!("Fetching {summary}"),
                _ => "Fetching web page".to_string(),
            },
        )
    }

    /// Maps to: CC `WebFetchTool.description(input)` (:72-80).
    fn description(&self, args: &serde_json::Value) -> String {
        args.get("url")
            .and_then(|value| value.as_str())
            .and_then(|url| ada_url::Url::parse(url, None).ok())
            .map_or_else(
                || "Claude wants to fetch content from this URL".to_string(),
                |url| format!("Claude wants to fetch content from {}", url.hostname()),
            )
    }

    /// Maps to: CC `WebFetchTool.shouldDefer` (:71).
    fn should_defer(&self) -> bool {
        true
    }

    /// Maps to: CC `WebFetchTool.maxResultSizeChars` (:70).
    fn max_result_size_chars(&self) -> usize {
        100_000
    }

    /// Maps to: CC `WebFetchTool.userFacingName()` (:81-83).
    fn user_facing_name(&self, _args: Option<&serde_json::Value>) -> String {
        "Fetch".to_string()
    }

    /// Maps to: CC `WebFetchTool.toAutoClassifierInput(input)` (:101-103).
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        let url = args
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        match args.get("prompt").and_then(|value| value.as_str()) {
            Some(prompt) if !prompt.is_empty() => format!("{url}: {prompt}"),
            _ => url.to_string(),
        }
    }

    /// Maps to: CC `WebFetchTool.validateInput(input)` (:191-204).
    fn validate_input(
        &self,
        args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::tool::ValidationResult {
        let url = args
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if utils::is_parseable_url(url) {
            crate::tool::ValidationResult::Ok
        } else {
            crate::tool::ValidationResult::error(
                format!("Error: Invalid URL \"{url}\". The URL provided could not be parsed."),
                1,
            )
        }
    }

    /// Maps to: CC `WebFetchTool.checkPermissions(input, context)` (:104-180).
    fn check_permissions(
        &self,
        args: &serde_json::Value,
        context: &crate::tool::ToolUseContext,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        use crate::types::permissions::{
            PermissionBehavior, PermissionRuleValue, PermissionUpdate, PermissionUpdateDestination,
        };
        use crate::utils::permissions::permission_result::{
            PermissionDecisionReason, PermissionResult,
        };

        let permission_context = &context.get_app_state().tool_permission_context;

        // `new URL(url)`; a throw falls through to the rule checks.
        if let Some(parsed_url) = args
            .get("url")
            .and_then(|value| value.as_str())
            .and_then(|url| ada_url::Url::parse(url, None).ok())
        {
            if preapproved::is_preapproved_host(parsed_url.hostname(), parsed_url.pathname()) {
                return PermissionResult::Allow {
                    updated_input: Some(args.clone()),
                    user_modified: None,
                    decision_reason: Some(PermissionDecisionReason::Other {
                        reason: "Preapproved host".to_string(),
                    }),
                    tool_use_id: None,
                    accept_feedback: None,
                    content_blocks: Vec::new(),
                };
            }
        }

        let rule_content = web_fetch_tool_input_to_permission_rule_content(args);
        let suggestions = || {
            vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    prompt::WEB_FETCH_TOOL_NAME,
                    Some(rule_content.clone()),
                )],
            }]
        };
        let rule_for = |behavior: PermissionBehavior, content: &str| {
            crate::utils::permissions::permissions::get_rule_by_contents_for_tool_name(
                permission_context,
                prompt::WEB_FETCH_TOOL_NAME,
                behavior,
            )
            .get(content)
            .cloned()
        };
        // DEVIATION(SECURITY): `evil.com.` names the same host as `evil.com`,
        // and CC's exact lookup lets `https://evil.com./` (or `evil.com%2e`,
        // `evil。com。`) past a `domain:evil.com` deny. Deny and ask rules are
        // also looked up under the hostname without its trailing dots; allow
        // rules and the preapproved list stay exact.
        let undotted_rule_content = rule_content
            .strip_prefix("domain:")
            .filter(|hostname| hostname.ends_with('.'))
            .map(|hostname| hostname.trim_end_matches('.'))
            .filter(|hostname| !hostname.is_empty())
            .map(|hostname| format!("domain:{hostname}"));
        let restrictive_rule_for = |behavior: PermissionBehavior| {
            rule_for(behavior, &rule_content).or_else(|| {
                undotted_rule_content
                    .as_deref()
                    .and_then(|content| rule_for(behavior, content))
            })
        };

        if let Some(rule) = restrictive_rule_for(PermissionBehavior::Deny) {
            return PermissionResult::Deny {
                message: format!(
                    "{} denied access to {rule_content}.",
                    prompt::WEB_FETCH_TOOL_NAME
                ),
                decision_reason: PermissionDecisionReason::Rule { rule },
                tool_use_id: None,
            };
        }
        if let Some(rule) = restrictive_rule_for(PermissionBehavior::Ask) {
            return PermissionResult::Ask {
                message: format!(
                    "Claude requested permissions to use {}, but you haven't granted it yet.",
                    prompt::WEB_FETCH_TOOL_NAME
                ),
                updated_input: None,
                decision_reason: Some(PermissionDecisionReason::Rule { rule }),
                suggestions: suggestions(),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
        if let Some(rule) = rule_for(PermissionBehavior::Allow, &rule_content) {
            return PermissionResult::Allow {
                updated_input: Some(args.clone()),
                user_modified: None,
                decision_reason: Some(PermissionDecisionReason::Rule { rule }),
                tool_use_id: None,
                accept_feedback: None,
                content_blocks: Vec::new(),
            };
        }

        PermissionResult::Ask {
            message: format!(
                "Claude requested permissions to use {}, but you haven't granted it yet.",
                prompt::WEB_FETCH_TOOL_NAME
            ),
            updated_input: None,
            decision_reason: None,
            suggestions: suggestions(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        }
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            let _ = request;
            let url = args
                .get("url")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let prompt = args
                .get("prompt")
                .and_then(|value| value.as_str())
                .unwrap_or_default();

            let start = std::time::Instant::now();
            let data = match utils::get_url_markdown_content(url, &context.abort_controller).await {
                Ok(utils::UrlMarkdownContent::Redirect(redirect)) => {
                    crate::tool::ToolOutput::WebFetch(web_fetch_redirect_output(
                        url,
                        prompt,
                        redirect,
                        start.elapsed().as_millis() as u64,
                    ))
                }
                Ok(utils::UrlMarkdownContent::Fetched(content)) => {
                    let result = if let Some(result) = preapproved_markdown_direct_result(
                        url,
                        &content.content_type,
                        &content.content,
                    ) {
                        Ok(result)
                    } else {
                        utils::apply_prompt_to_markdown(
                            prompt,
                            &content.content,
                            &context.abort_controller,
                            context.is_non_interactive_session,
                            utils::is_preapproved_url(url),
                        )
                        .await
                    };

                    match result {
                        Ok(mut result) => {
                            append_binary_content_note(
                                &mut result,
                                &content.content_type,
                                content.persisted_path.as_deref(),
                                content.persisted_size,
                                content.bytes,
                            );
                            crate::tool::ToolOutput::WebFetch(Output {
                                bytes: content.bytes,
                                code: i64::from(content.code),
                                code_text: content.code_text,
                                result,
                                duration_ms: start.elapsed().as_millis() as u64,
                                url: url.to_string(),
                            })
                        }
                        Err(error) => web_fetch_error_output(error.to_string()),
                    }
                }
                Err(error) => web_fetch_error_output(error.to_string()),
            };

            crate::tool::ToolResult {
                data,
                new_messages: Vec::new(),
            }
        })
    }

    /// Maps to: CC `tools/WebFetchTool/WebFetchTool.ts`
    /// `mapToolResultToToolResultBlockParam` (:303-309).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::WebFetch(output) => (
                output.result.clone(),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>WebFetch returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// WebFetch carries no display shape — the raw the trait projects
    /// below is what renders (`renderToolResultMessage` parses it with the
    /// tool's own output schema). A live `Output` is typed, so its projection
    /// always parses; the emit gate never fires here, unlike the cold paths
    /// that must gate on `ui::parse_output`.
    /// Maps to: CC recording WebFetchTool's `Output` as the message's
    /// `toolUseResult`. A failure records the `Error: …` string, matching the
    /// string `toolUseResult` CC keeps for errored fetches.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::WebFetch(output) => {
                Some(crate::tools::web_fetch_tool::ui::output_to_value(output))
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
    fn web_fetch_redirect_output_returns_official_success_schema() {
        use crate::tool::ToolCall;

        let tool = WebFetchTool;
        let output = web_fetch_redirect_output(
            "https://example.com/docs",
            "summarize",
            utils::RedirectInfo {
                original_url: "https://example.com/docs".to_string(),
                redirect_url: "https://other.example/docs".to_string(),
                status_code: 308,
            },
            12,
        );
        assert_eq!(output.bytes, output.result.len());
        assert_eq!(output.code, 308);
        assert_eq!(output.code_text, "Permanent Redirect");
        assert_eq!(output.duration_ms, 12);
        assert_eq!(output.url, "https://example.com/docs");
        assert!(output.result.contains("REDIRECT DETECTED"));

        let data = crate::tool::ToolOutput::WebFetch(output);
        let (content, status) =
            tool.map_tool_result_to_tool_result_block_param(&data, "toolu_web_fetch");
        assert_eq!(status, crate::types::message::ToolResultStatus::Success);
        assert!(content.contains("Please use WebFetch again"));
        // No WebFetch display shape — the trait projects the raw
        // `toolUseResult` with every schema field intact.
        let raw = tool
            .tool_use_result(&data)
            .expect("web fetch projects raw output");
        assert_eq!(raw["code"], serde_json::json!(308));
        assert_eq!(raw["codeText"], serde_json::json!("Permanent Redirect"));
        assert!(
            raw["result"]
                .as_str()
                .is_some_and(|result| result.contains("REDIRECT DETECTED"))
        );
        // The live projection always satisfies the tool's own output schema.
        assert!(crate::tools::web_fetch_tool::ui::parse_output(&raw).is_some());
    }

    /// `new URL` reads `\` as a path separator in a special URL, so the host
    /// is evil.com: not preapproved, and a `domain:evil.com` deny applies. The
    /// request would go to evil.com too, so the check and the fetch agree.
    #[test]
    fn web_fetch_check_permissions_reads_the_whatwg_host() {
        use crate::tool::ToolCall;
        use crate::types::permissions::{PermissionRuleSource, PermissionRuleValue};
        use crate::utils::permissions::permission_result::PermissionResult;

        let input = serde_json::json!({
            "url": "https://evil.com\\@docs.python.org/",
            "prompt": "p"
        });
        let context = crate::tool::ToolUseContext::default();
        assert!(!matches!(
            WebFetchTool.check_permissions(&input, &context),
            PermissionResult::Allow { .. }
        ));
        context
            .tool_permission_context_mut()
            .always_deny_rules
            .insert(
                PermissionRuleSource::Session,
                vec![PermissionRuleValue::new(
                    "WebFetch",
                    Some("domain:evil.com".to_string()),
                )],
            );
        assert!(matches!(
            WebFetchTool.check_permissions(&input, &context),
            PermissionResult::Deny { message, .. }
            if message == "WebFetch denied access to domain:evil.com."
        ));
        // The schema rewrites the value to the `href` the check then reads.
        assert_eq!(
            crate::utils::zod::safe_parse(input_schema(), &input).unwrap()["url"],
            "https://evil.com/@docs.python.org/"
        );
        // A preapproved host still passes.
        assert!(matches!(
            WebFetchTool.check_permissions(
                &serde_json::json!({"url": "https://docs.python.org/3/", "prompt": "p"}),
                &crate::tool::ToolUseContext::default(),
            ),
            PermissionResult::Allow { .. }
        ));
    }
}

#[cfg(test)]
mod phase_tp_d_tests {
    use super::*;
    use crate::tools::web_search_tool::phase_tp_d_tests::{
        Api, Reply, api_env, message_end, message_start, text_block,
    };
    use crate::utils::test_env::TEST_ENV_LOCK;

    const TRUNCATION_NOTE: &str = "\n\n[Content truncated due to length...]";

    fn scratch(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "cometix-phase-web-fetch-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    fn text_reply(text: &str) -> Reply {
        let mut events = vec![message_start()];
        events.extend(text_block(0, text));
        events.extend(message_end());
        Reply::Sse(events)
    }

    /// The text of the one user message a request sent.
    fn user_text(body: &serde_json::Value) -> String {
        match &body["messages"][0]["content"] {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect(),
            other => panic!("no user content in {other}"),
        }
    }

    /// `applyPromptToMarkdown` against a loopback API answering `reply`,
    /// with the request bodies it sent.
    async fn apply(
        markdown: &str,
        reply: Reply,
        abort_controller: &crate::tool::AbortController,
    ) -> (anyhow::Result<String>, Vec<serde_json::Value>) {
        let config_dir = scratch("apply");
        let api = Api::start(vec![reply]).await;
        let env = api_env(&api, &config_dir);
        let result =
            utils::apply_prompt_to_markdown("Summarize", markdown, abort_controller, false, false)
                .await;
        drop(env);
        crate::utils::config::set_test_global_config(None);
        let _ = std::fs::remove_dir_all(&config_dir);
        (result, api.bodies())
    }

    /// CC `WebFetchTool/utils.ts:492-496`: the 100 000 cap counts UTF-16
    /// code units (`content.length`). 40 000 CJK characters are 120 000
    /// bytes but 40 000 units, so nothing is cut; 50 001 emoji are 100 002
    /// units and keep 50 000. Where CC's `slice` would split a surrogate
    /// pair (`a` + 50 000 emoji), the cut falls before that character.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn markdown_is_capped_by_utf16_units_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let controller = crate::tool::AbortController::default();
        let cjk = "字".repeat(40_000);
        let emoji = "😀".repeat(50_001);
        let odd = format!("a{}", "😀".repeat(50_000));
        for (markdown, kept, truncated) in [
            (cjk.clone(), cjk.clone(), false),
            (emoji.clone(), "😀".repeat(50_000), true),
            (odd.clone(), format!("a{}", "😀".repeat(49_999)), true),
        ] {
            let (result, bodies) = apply(&markdown, text_reply("ok"), &controller).await;
            assert_eq!(result.expect("the model answers"), "ok");
            let sent = user_text(&bodies[0]);
            let expected = if truncated {
                format!("---\n{kept}{TRUNCATION_NOTE}\n---")
            } else {
                format!("---\n{kept}\n---")
            };
            assert!(
                sent.contains(&expected),
                "{} chars kept of {}",
                kept.chars().count(),
                markdown.chars().count()
            );
        }
    }

    /// CC `WebFetchTool.ts:264-268`: a preapproved host's `text/markdown`
    /// under 100 000 UTF-16 units is returned as it is — non-ASCII text
    /// counted by its units, not its bytes.
    #[test]
    fn preapproved_markdown_is_returned_directly_by_its_utf16_length_like_official() {
        let url = "https://docs.python.org/3/";
        let cjk = "字".repeat(40_000);
        assert_eq!(
            preapproved_markdown_direct_result(url, "text/markdown; charset=utf-8", &cjk),
            Some(cjk.clone())
        );
        let long = "😀".repeat(50_000);
        assert_eq!(
            preapproved_markdown_direct_result(url, "text/markdown", &long),
            None
        );
        assert_eq!(
            preapproved_markdown_direct_result("https://example.com/", "text/markdown", &cjk),
            None
        );
    }

    /// CC `queryHaiku` hands an API error back as its reply
    /// (`claude.ts:709-750`, `:2258-2290`), so the fetch's result is that
    /// `API Error: …` text (`WebFetchTool/utils.ts:503-529`), not a throw.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn an_api_error_is_the_fetch_result_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (result, _) = apply(
            "page",
            Reply::Error("400 Bad Request", "invalid_request_error"),
            &crate::tool::AbortController::default(),
        )
        .await;
        let text = result.expect("an API error is the reply");
        assert!(text.starts_with("API Error"), "{text}");
    }

    /// CC `WebFetchTool/utils.ts:522-529`: only a first block with text is
    /// the answer; a reply whose first block is thinking is
    /// `No response from model`.
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn a_reply_without_a_leading_text_block_is_no_response_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut events = vec![message_start()];
        events.extend([
            serde_json::json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            serde_json::json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "considering"}}),
            serde_json::json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "signature_delta", "signature": "sig"}}),
            serde_json::json!({"type": "content_block_stop", "index": 0}),
        ]);
        events.extend(message_end());
        let (result, _) = apply(
            "page",
            Reply::Sse(events),
            &crate::tool::AbortController::default(),
        )
        .await;
        assert_eq!(result.expect("the model answers"), "No response from model");
    }

    /// CC `applyPromptToMarkdown` goes straight to `queryHaiku`, whose
    /// already-aborted request ends in `Request was aborted.`
    /// (`claude.ts:741-746`).
    #[tokio::test(flavor = "current_thread")]
    #[allow(clippy::await_holding_lock)]
    async fn an_already_aborted_fetch_ends_in_the_request_abort_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let controller = crate::tool::AbortController::default();
        controller.abort();
        let (result, _) = apply("page", text_reply("too late"), &controller).await;
        let error = result.expect_err("an aborted request answers nothing");
        assert!(
            error.to_string().contains("Request was aborted."),
            "{error:#}"
        );
    }
}
