//! User input normalization.
//! Maps to official `utils/processUserInput/processUserInput.ts`: turn submitted
//! input into transcript messages plus a `shouldQuery` decision. Slash commands
//! are routed through `process_slash_command`, mirroring upstream's split while
//! returning typed Rust actions for REPL-owned local command UI side effects.

pub mod process_bash_command;
pub mod process_slash_command;
pub mod process_text_prompt;

use self::process_slash_command::SlashCommandAction;
use crate::commands::Command;
use crate::constants::query_source::QuerySource;
use crate::types::message::RenderableMessage;
use std::sync::Arc;

/// Subset of official prompt input modes currently needed by CometixCode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessInputMode {
    Prompt,
}

/// Maps to: CC `string | Array<ContentBlockParam>`, the input
/// `processUserInput` and `QueryEngine.submitMessage` take
/// (`processUserInput.ts:300-344`, `QueryEngine.ts:209-212`) and print's
/// queue holds as `PromptValue` (`print.ts:417`). Blocks are kept as sent.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptValue {
    Text(String),
    Blocks(Vec<serde_json::Value>),
}

impl From<String> for PromptValue {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl PromptValue {
    /// A queued command's value as CC holds it: a string, or blocks.
    pub fn from_json(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Array(blocks) => Self::Blocks(blocks),
            serde_json::Value::String(text) => Self::Text(text),
            other => Self::Text(other.to_string()),
        }
    }

    /// JS `${value}`, as CC interpolates the input into the hook blocking
    /// message (`processUserInput.ts:202`): the string, or the array's
    /// elements joined with `,` (`Array.prototype.toString`) — a block, an
    /// object, is `[object Object]`, a string element itself, `null` empty.
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .map(|block| match block {
                    serde_json::Value::String(text) => text.clone(),
                    serde_json::Value::Null => String::new(),
                    serde_json::Value::Object(_) => "[object Object]".to_string(),
                    other => Self::from_json(other.clone()).to_js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
        }
    }

    /// The value as CC holds it in JSON: a string, or an array of blocks.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Text(text) => serde_json::Value::String(text.clone()),
            Self::Blocks(blocks) => serde_json::Value::Array(blocks.clone()),
        }
    }

    /// Maps to: CC `processUserInput.ts:300-344` `inputString`: the string,
    /// or the last block's text when that block is a text block.
    pub fn input_string(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Blocks(blocks) => blocks
                .last()
                .filter(|block| {
                    block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                })
                .map(|block| {
                    block
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                }),
        }
    }

    /// Maps to: CC `processUserInput.ts:337-344` `precedingInputBlocks`: a
    /// block input's blocks before its last one when that is a text block,
    /// all of them otherwise; none for a string.
    pub fn preceding_input_blocks(&self) -> &[serde_json::Value] {
        match self {
            Self::Text(_) => &[],
            Self::Blocks(blocks) if self.input_string().is_some() => &blocks[..blocks.len() - 1],
            Self::Blocks(blocks) => blocks,
        }
    }

    /// Maps to: CC `getContentText` (`messages.ts:2903-2913`): the string,
    /// or the text blocks joined by newlines and JS-trimmed, `None` when
    /// that is empty.
    pub fn content_text(&self) -> Option<String> {
        use crate::utils::string_utils::JsTrim;
        match self {
            Self::Text(text) => Some(text.clone()),
            Self::Blocks(blocks) => {
                let joined = blocks
                    .iter()
                    .filter(|block| {
                        block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                    })
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                Some(joined.js_trim().to_string()).filter(|text| !text.is_empty())
            }
        }
    }
}

/// Maps to: CC `processUserInput.ts:316-336`: each image block of a block
/// input resized as the API needs it (`maybeResizeAndDownsampleImageBlock`),
/// with a metadata text for each resized image that has one
/// (`createImageMetadataText`); other blocks as they are. CC does this at
/// the top of `processUserInputBase`, where a failed resize throws out of
/// the submit; the port's base cannot fail, so its one block-input caller
/// (the QueryEngine) normalizes first and hands both results in — nothing
/// observable comes between the two in CC.
pub fn normalize_input_blocks(
    blocks: Vec<serde_json::Value>,
) -> Result<(Vec<serde_json::Value>, Vec<String>), crate::utils::image_resizer::ImageResizeError> {
    let mut image_metadata_texts = Vec::new();
    let mut processed = Vec::with_capacity(blocks.len());
    for block in blocks {
        if block.get("type").and_then(serde_json::Value::as_str) == Some("image") {
            let (resized, dimensions) =
                crate::utils::image_resizer::maybe_resize_and_downsample_image_block(block)?;
            if let Some(text) = dimensions.and_then(|dimensions| {
                crate::utils::image_resizer::create_image_metadata_text(&dimensions, None)
            }) {
                image_metadata_texts.push(text);
            }
            processed.push(resized);
        } else {
            processed.push(block);
        }
    }
    Ok((processed, image_metadata_texts))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessUserInputParams {
    pub input: PromptValue,
    /// CC `imageMetadataTexts` (`processUserInput.ts:303-327`): what
    /// [`normalize_input_blocks`] returned for a block input, which
    /// [`add_image_metadata_message`] turns into a meta message after the
    /// input's messages — a slash command's (`:550`) or a plain prompt's
    /// (`:577-588`); the bash and ultraplan paths (`:492`, `:519-528`) take
    /// no block input in the port. Empty for a string input.
    pub image_metadata_texts: Vec<String>,
    pub uuid: Option<String>,
    pub mode: ProcessInputMode,
    /// Maps to CC `processUserInput`'s `preExpansionInput`. The queue keeps
    /// this raw text beside the expanded value so keyword-sensitive owners can
    /// inspect the same representation as the original implementation.
    pub pre_expansion_input: Option<String>,
    /// Maps to CC `QueuedCommand.skipSlashCommands`; bridge/remote input with
    /// this flag is model text even when it begins with `/`.
    pub skip_slash_commands: bool,
    /// Maps to CC `QueuedCommand.isMeta` / `processTextPrompt(..., isMeta)`.
    /// Meta prompts remain model-visible but are hidden from the normal
    /// transcript projection.
    pub is_meta: bool,
    /// Maps to CC `ToolUseContext.options.commands`, resolved once at launch.
    pub commands: Arc<Vec<Command>>,
    /// Maps to the `ToolUseContext` passed into command `call` /
    /// `getPromptForCommand` implementations.
    pub tool_use_context: crate::tool::ToolUseContext,
    /// Maps to CC `processUserInput`'s `imageContentBlocks` / `imagePasteIds`
    /// (`processTextPrompt.ts:66-88`). Both ride into the ONE user message the
    /// prompt path mints, so pasted images are blocks of the submitted prompt
    /// rather than a message of their own.
    pub image_content_blocks: Vec<crate::types::message::UserContent>,
    pub image_paste_ids: Vec<u32>,
}

/// Rust counterpart to official `ProcessUserInputBaseResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessUserInputBaseResult {
    pub messages: Vec<RenderableMessage>,
    pub should_query: bool,
    /// Maps to CC `ProcessUserInputBaseResult.allowedTools`.
    /// Omission has the submit boundary's default-empty semantics; prompt
    /// commands set `Some`, including an explicitly empty list.
    pub allowed_tools: Option<Vec<String>>,
    pub local_action: Option<SlashCommandAction>,
    pub query_source: QuerySource,
    /// Maps to CC `ProcessUserInputBaseResult.model`: a prompt command's own
    /// model, for this ask only (`QueryEngine.ts:488`).
    pub model: Option<String>,
    /// Maps to CC `ProcessUserInputBaseResult.effort` (`processUserInput.ts:75`):
    /// a prompt command's own effort, which the REPL lays over this turn's
    /// `getAppState` (`REPL.tsx:3688-3696`).
    pub effort: Option<crate::utils::effort::EffortValue>,
    /// Maps to CC `ProcessUserInputBaseResult.resultText`: the text a
    /// non-querying input leaves as the headless result (`QueryEngine.ts:625`).
    pub result_text: Option<String>,
}

/// Maps to: CC `processUserInput.ts:275` `MAX_HOOK_OUTPUT_LENGTH`.
const MAX_HOOK_OUTPUT_LENGTH: usize = 10_000;

/// Maps to: CC `processUserInput.ts:274-280` `applyTruncation`.
fn apply_truncation(content: &str) -> String {
    if content.chars().count() > MAX_HOOK_OUTPUT_LENGTH {
        // CC slices by UTF-16 code units; Rust slices by chars so the cut
        // never lands inside a codepoint. The limit is a guard, not a wire
        // format, so the one-unit difference on astral characters is inert.
        let head: String = content.chars().take(MAX_HOOK_OUTPUT_LENGTH).collect();
        format!("{head}… [output truncated - exceeded {MAX_HOOK_OUTPUT_LENGTH} characters]")
    } else {
        content.to_string()
    }
}

/// Folds `UserPromptSubmit` hook results into the submission.
///
/// Maps to: CC `processUserInput.ts:180-262` — the loop that runs after
/// `processUserInputBase` and only when `shouldQuery` is still true (`:171-173`
/// returns local-command results untouched).
///
/// The four outcomes, in CC's order:
/// 1. `blockingError` — REPLACE the messages with one system warning that
///    quotes the original prompt, and stop. The user's own row is erased:
///    the hook rejected the submission, so nothing should reach the model.
/// 2. `preventContinuation` — APPEND a plain user message and stop, keeping
///    the original prompt in context (CC's comment at `:211-212`).
/// 3. `additionalContext` — append one `hook_additional_context` attachment.
/// 4. a hook message — append it; `hook_success` gets truncated content and is
///    dropped when it has none.
///
/// Consumed by [`process_user_input`], which owns *when* this runs.
pub fn apply_user_prompt_submit_hook_results(
    result: &mut ProcessUserInputBaseResult,
    original_prompt: &str,
    hook_results: &[crate::services::hooks::HookResult],
) {
    for hook_result in hook_results {
        if let Some(blocking) = &hook_result.blocking_error {
            let message =
                crate::services::hooks::prompt::get_user_prompt_submit_hook_blocking_message(
                    blocking,
                );
            // CC `processUserInput.ts:194-208` returns a new result holding
            // only the warning, `shouldQuery: false` and the allowed tools:
            // a prompt command's model, effort, text and action go with it.
            result.messages = vec![RenderableMessage::system_notice(
                uuid::Uuid::new_v4().to_string(),
                format!("{message}\n\nOriginal prompt: {original_prompt}"),
                crate::types::message::SystemMessageLevel::Warning,
            )];
            result.should_query = false;
            result.model = None;
            result.effort = None;
            result.result_text = None;
            result.local_action = None;
            return;
        }

        if hook_result.prevent_continuation {
            let message = match &hook_result.stop_reason {
                Some(reason) => format!("Operation stopped by hook: {reason}"),
                None => "Operation stopped by hook".to_string(),
            };
            result.messages.push(RenderableMessage::user(
                uuid::Uuid::new_v4().to_string(),
                message,
            ));
            result.should_query = false;
            return;
        }

        if let Some(additional_context) = &hook_result.additional_context {
            result.messages.push(RenderableMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                kind: crate::types::message::RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::HookAdditionalContext {
                        // CC maps the whole `additionalContexts` array through
                        // `applyTruncation`; the Rust hook result aggregates to
                        // one string, so this is that array with one entry.
                        content: vec![apply_truncation(additional_context)],
                        hook_name: "UserPromptSubmit".to_string(),
                        tool_use_id: format!("hook-{}", uuid::Uuid::new_v4()),
                        hook_event: "UserPromptSubmit".to_string(),
                    },
                ),
            });
        }

        // CC `:238-261`: the hook's message — a `hook_success` attachment is
        // skipped when empty and truncated otherwise; any other is kept.
        if let Some(message) = &hook_result.message {
            match &message.attachment {
                crate::utils::attachments::Attachment::HookSuccess { content, .. }
                    if content.is_empty() => {}
                crate::utils::attachments::Attachment::HookSuccess { .. } => {
                    let mut attachment = message.attachment.clone();
                    if let crate::utils::attachments::Attachment::HookSuccess { content, .. } =
                        &mut attachment
                    {
                        *content = apply_truncation(content);
                    }
                    result.messages.push(RenderableMessage {
                        uuid: message.uuid.clone(),
                        kind: crate::types::message::RenderableMessageKind::Attachment(attachment),
                    });
                }
                attachment => result.messages.push(RenderableMessage {
                    uuid: message.uuid.clone(),
                    kind: crate::types::message::RenderableMessageKind::Attachment(
                        attachment.clone(),
                    ),
                }),
            }
        }

        // A JSON hook's `systemMessage` (the port's own carrier for it).
        if let Some(system_message) = &hook_result.system_message {
            if !system_message.is_empty() {
                result.messages.push(RenderableMessage::system_notice(
                    uuid::Uuid::new_v4().to_string(),
                    apply_truncation(system_message),
                    crate::types::message::SystemMessageLevel::Info,
                ));
            }
        }
    }
}

/// Maps to: CC `processUserInput.ts:141-268` `processUserInput(...)` — the
/// outer layer.
///
/// CC splits the submit pipeline in two. `processUserInputBase` dispatches the
/// input (slash / bash / text); `processUserInput` wraps it to await the
/// `UserPromptSubmit` hooks, which may erase the submission or stop the turn
/// before anything reaches the model. Only the inner half had been ported, and
/// it had taken the outer name — the giveaway being that its result type was
/// already `ProcessUserInputBaseResult`, which belongs to the inner half.
///
/// The hook loop runs only when `should_query` survived the dispatch: CC
/// returns local-command results untouched at `:171-173`.
pub async fn process_user_input(params: ProcessUserInputParams) -> ProcessUserInputBaseResult {
    // The hooks get `getContentText(input) || ''` (`:180`) and the blocking
    // message quotes `${input}` (`:202`): the submitted input, not anything
    // the dispatch produced.
    let hook_input = params.input.content_text().unwrap_or_default();
    let quoted_input = params.input.to_js_string();
    // CC passes `appState.toolPermissionContext.mode` (`:184`), off the
    // `appState` it read on entry (`:151`).
    let permission_mode = crate::utils::permissions::permission_mode::permission_mode_internal_name(
        params
            .tool_use_context
            .get_app_state()
            .tool_permission_context
            .mode,
    );
    // CC `hooks.ts:3836`: `toolUseContext.agentId ?? getSessionId()`. Read
    // before the dispatch, which consumes `params`.
    let session_id = params
        .tool_use_context
        .agent_id
        .clone()
        .unwrap_or_else(crate::bootstrap::state::get_session_id);

    let result = process_user_input_base(params);
    continue_processed_user_input(
        result,
        &hook_input,
        &quoted_input,
        permission_mode,
        &session_id,
    )
    .await
}

/// Maps to: CC `processUserInput.ts:174-262`, after awaited local-JSX onDone.
/// The native UI action returns before its dialog completes, so that caller
/// resumes this SAME hook tail with the input/mode/session captured at dispatch.
/// PORTING.md async callback mapping; no second hook implementation.
/// `hook_input` is what the hooks get (`getContentText(input) || ''`,
/// `:180`), `quoted_input` what a blocking message quotes (`${input}`,
/// `:202`, [`PromptValue::to_js_string`]); for a string input both are the
/// string.
pub(crate) async fn continue_processed_user_input(
    mut result: ProcessUserInputBaseResult,
    hook_input: &str,
    quoted_input: &str,
    permission_mode: &str,
    session_id: &str,
) -> ProcessUserInputBaseResult {
    if !result.should_query {
        return result;
    }

    // CC's `hasHookForEvent` (`hooks.ts:1582-1593`) considers three sources:
    // the settings snapshot, the registered plugin hooks, and the session's own
    // `appState.sessionHooks`. `load_hooks_config()` covers the first two; the
    // third has to be merged in, the way `tool_execution.rs:3468-3476` and
    // `run_agent.rs:1170` already do — including their `allow_managed_hooks_only`
    // gate.
    let loaded = crate::services::hooks::load_hooks_config();
    let mut hooks_config = loaded.config;
    if !loaded.allow_managed_hooks_only {
        crate::utils::hooks::session_hooks::merge_session_hooks_into_config(
            &mut hooks_config,
            session_id,
        );
    }
    let hook_results = crate::services::hooks::prompt::execute_user_prompt_submit_hooks(
        &hooks_config,
        hook_input,
        permission_mode,
        Vec::new(),
    )
    .await;
    apply_user_prompt_submit_hook_results(&mut result, quoted_input, &hook_results);
    result
}

/// Maps to: CC `processUserInput.ts:269+` `processUserInputBase(...)` — the
/// dispatch half, with no hook awareness. Callers that submit on a user's
/// behalf want [`process_user_input`] instead.
pub fn process_user_input_base(params: ProcessUserInputParams) -> ProcessUserInputBaseResult {
    // `:337-344`: a block input's command text is its last block's, when
    // that block is text.
    let input_string = params.input.input_string().map(str::to_owned);
    let mut result = match params.mode {
        // CC `processUserInput.ts:536` tests the input as given; the REPL
        // trims it before it is queued (`handlePromptSubmit.ts:337`). A block
        // input's blocks before its command text go with it (`:533-548`).
        ProcessInputMode::Prompt
            if !params.skip_slash_commands
                && input_string
                    .as_deref()
                    .is_some_and(|input| input.starts_with('/')) =>
        {
            process_slash_command::process_slash_command_with_context(
                input_string.as_deref().unwrap_or_default(),
                params.uuid,
                params.commands.as_slice(),
                &params.tool_use_context,
                params.image_content_blocks,
                crate::utils::conversation::user_content_from_input_blocks(
                    params.input.preceding_input_blocks().iter().cloned(),
                ),
            )
        }
        ProcessInputMode::Prompt => process_text_prompt::process_text_prompt(
            params.input,
            params.uuid,
            // CC `processUserInput` reads
            // `appState.toolPermissionContext.mode`
            // (`processUserInput.ts:151,165`) and threads it into
            // `processTextPrompt`.
            Some(
                params
                    .tool_use_context
                    .get_app_state()
                    .tool_permission_context
                    .mode,
            ),
            params.image_content_blocks,
            params.image_paste_ids,
            params.is_meta,
        ),
    };
    // `:550`, `:577-588`: after the command's or the prompt's messages.
    add_image_metadata_message(&mut result, params.image_metadata_texts);
    result
}

/// Maps to: CC `processUserInput.ts:591-605` `addImageMetadataMessage`: the
/// resized images' metadata texts, when there are any, as one meta user
/// message after the input's.
pub(crate) fn add_image_metadata_message(
    result: &mut ProcessUserInputBaseResult,
    image_metadata_texts: Vec<String>,
) {
    if !image_metadata_texts.is_empty() {
        result.messages.push(RenderableMessage::user_blocks(
            uuid::Uuid::new_v4().to_string(),
            image_metadata_texts
                .into_iter()
                .map(|text| crate::types::message::UserContent::MetaText(text.into()))
                .collect(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{RenderableMessageKind, SystemMessage};
    use crate::utils::test_env::{IsolatedProjectSettings, TEST_ENV_LOCK};

    fn queried_result() -> ProcessUserInputBaseResult {
        ProcessUserInputBaseResult {
            messages: vec![RenderableMessage::user("u1", "the prompt")],
            should_query: true,
            allowed_tools: None,
            local_action: None,
            query_source: QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        }
    }

    fn hook(
        build: impl FnOnce(&mut crate::services::hooks::HookResult),
    ) -> Vec<crate::services::hooks::HookResult> {
        let mut result = crate::services::hooks::HookResult::default();
        build(&mut result);
        vec![result]
    }

    /// Maps to: CC `processUserInput.ts:194-209` — the blocking branch REPLACES
    /// the messages, so the user's own row never reaches the model, and quotes
    /// the prompt back so they can see what was rejected.
    #[test]
    fn blocking_hook_replaces_the_submission_with_one_warning() {
        let mut result = queried_result();
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| {
                hook.blocking_error = Some(crate::services::hooks::HookBlockingError {
                    blocking_error: "no secrets please".to_string(),
                    command: "guard.sh".to_string(),
                });
            }),
        );

        assert!(!result.should_query);
        assert_eq!(result.messages.len(), 1, "the user row is erased");
        assert!(matches!(
            &result.messages[0].kind,
            RenderableMessageKind::System(SystemMessage::Informational { content, .. })
                if content == "UserPromptSubmit operation blocked by hook:\nno secrets please\n\nOriginal prompt: the prompt"
        ));
    }

    /// Maps to: CC `processUserInput.ts:211-223` — unlike blocking, this KEEPS
    /// the original prompt in context and only appends the stop notice.
    #[test]
    fn prevent_continuation_appends_a_notice_and_keeps_the_prompt() {
        let mut result = queried_result();
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| {
                hook.prevent_continuation = true;
                hook.stop_reason = Some("busy".to_string());
            }),
        );

        assert!(!result.should_query);
        assert_eq!(result.messages.len(), 2, "the user row survives");
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::User { message }
                if matches!(
                    message.first_content_block(),
                    Some(crate::types::message::UserContent::Text(text))
                        if text == "Operation stopped by hook: busy"
                )
        ));
    }

    /// Maps to: CC `processUserInput.ts:226-240` — additional context rides an
    /// attachment and the turn still queries.
    #[test]
    fn additional_context_becomes_an_attachment_without_stopping_the_turn() {
        let mut result = queried_result();
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| {
                hook.additional_context = Some("branch is main".to_string());
            }),
        );

        assert!(result.should_query, "additional context is not a blocker");
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::Attachment(
                crate::utils::attachments::Attachment::HookAdditionalContext { content, hook_name, .. }
            ) if content == &vec!["branch is main".to_string()] && hook_name == "UserPromptSubmit"
        ));
    }

    /// CC `processUserInput.ts:194-208`: the blocked result is a new object —
    /// a prompt command's model, effort and text do not survive it.
    #[test]
    fn a_blocked_prompt_command_keeps_no_model_like_official() {
        let mut result = queried_result();
        result.model = Some("claude-haiku-test".to_string());
        result.effort = Some(crate::utils::effort::EffortValue::Named("low".into()));
        result.result_text = Some("text".to_string());
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| {
                hook.blocking_error = Some(crate::services::hooks::HookBlockingError {
                    blocking_error: "no".to_string(),
                    command: "guard.sh".to_string(),
                });
            }),
        );

        assert_eq!((result.model, result.result_text), (None, None));
        assert_eq!(result.effort, None);
    }

    /// CC `processUserInput.ts:238-261`: the hook's message joins the input —
    /// a `hook_success` attachment truncated, or skipped when empty.
    #[test]
    fn a_hook_message_joins_the_input_like_official() {
        let success = |content: &str| {
            crate::types::message::AttachmentMessage::new(
                crate::utils::attachments::Attachment::HookSuccess {
                    content: content.to_string(),
                    hook_name: "UserPromptSubmit".to_string(),
                    tool_use_id: "t".to_string(),
                    hook_event: "UserPromptSubmit".to_string(),
                    stdout: None,
                    stderr: None,
                    exit_code: Some(0),
                    command: None,
                    duration_ms: None,
                },
            )
        };
        let mut result = queried_result();
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| hook.message = Some(success("said hi"))),
        );
        assert!(result.should_query);
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::Attachment(
                crate::utils::attachments::Attachment::HookSuccess { content, .. }
            ) if content == "said hi"
        ));

        let mut empty = queried_result();
        apply_user_prompt_submit_hook_results(
            &mut empty,
            "the prompt",
            &hook(|hook| hook.message = Some(success(""))),
        );
        assert_eq!(empty.messages.len(), 1);
    }

    /// CC `processUserInput.ts:536`: only input that starts with `/` is a
    /// slash command; a leading space makes it a prompt.
    #[test]
    fn slash_input_is_tested_as_given_like_official() {
        let result = process_user_input_base(params(" /cost"));
        assert!(result.should_query);
        assert_eq!(result.result_text, None);
    }

    /// Maps to: CC `processUserInput.ts:274-280` `applyTruncation`.
    #[test]
    fn hook_output_over_the_limit_is_truncated() {
        let mut result = queried_result();
        let long = "x".repeat(MAX_HOOK_OUTPUT_LENGTH + 50);
        apply_user_prompt_submit_hook_results(
            &mut result,
            "the prompt",
            &hook(|hook| hook.additional_context = Some(long)),
        );

        let RenderableMessageKind::Attachment(
            crate::utils::attachments::Attachment::HookAdditionalContext { content, .. },
        ) = &result.messages[1].kind
        else {
            panic!("expected the hook attachment");
        };
        assert!(content[0].ends_with(&format!(
            "… [output truncated - exceeded {MAX_HOOK_OUTPUT_LENGTH} characters]"
        )));
    }

    #[test]
    fn process_user_input_uses_launch_command_snapshot_instead_of_global_registry() {
        // A registered command whose name is no path under `/` (which would
        // make it a prompt, `processSlashCommand.tsx:430-436`).
        let result = process_user_input_base(ProcessUserInputParams {
            input: PromptValue::Text("/cost".to_string()),
            image_metadata_texts: Vec::new(),
            uuid: Some("command-snapshot".to_string()),
            mode: ProcessInputMode::Prompt,
            pre_expansion_input: None,
            skip_slash_commands: false,
            is_meta: false,
            commands: Arc::new(Vec::new()),
            tool_use_context: crate::tool::ToolUseContext::default(),
            image_content_blocks: Vec::new(),
            image_paste_ids: Vec::new(),
        });

        // Not in the launch snapshot, so an unknown skill
        // (processSlashCommand.tsx:443-470) after the caveat.
        assert_eq!(result.result_text.as_deref(), Some("Unknown skill: cost"));
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::User { .. }
        ));
    }

    fn params(input: &str) -> ProcessUserInputParams {
        ProcessUserInputParams {
            input: PromptValue::Text(input.to_string()),
            image_metadata_texts: Vec::new(),
            uuid: Some("outer-layer".to_string()),
            mode: ProcessInputMode::Prompt,
            pre_expansion_input: None,
            skip_slash_commands: false,
            is_meta: false,
            commands: Arc::new(Vec::new()),
            tool_use_context: crate::tool::ToolUseContext::default(),
            image_content_blocks: Vec::new(),
            image_paste_ids: Vec::new(),
        }
    }

    /// CC `processUserInput.ts:337-344` `inputString` (the last block's text
    /// when it is a text block) and `getContentText` (`messages.ts:2903-2913`,
    /// the text blocks joined and trimmed, `null` when empty).
    #[test]
    fn a_prompt_values_input_string_and_content_text_like_official() {
        let text = |text: &str| serde_json::json!({"type": "text", "text": text});
        let image = serde_json::json!({"type": "image",
            "source": {"type": "url", "url": "https://e.invalid/a.png"}});

        let value = PromptValue::Text(" hi ".to_string());
        assert_eq!(value.input_string(), Some(" hi "));
        assert_eq!(value.content_text().as_deref(), Some(" hi "));
        assert_eq!(value.to_json(), serde_json::json!(" hi "));

        let value = PromptValue::Blocks(vec![text(" one"), image.clone(), text("/two ")]);
        assert_eq!(value.input_string(), Some("/two "));
        assert_eq!(value.content_text().as_deref(), Some("one\n/two"));
        assert_eq!(
            PromptValue::from_json(value.to_json()),
            value,
            "a value round-trips through JSON"
        );

        assert_eq!(
            value.preceding_input_blocks(),
            [text(" one"), image.clone()]
        );

        let value = PromptValue::Blocks(vec![text("first"), image.clone()]);
        assert_eq!(value.input_string(), None, "the last block is not text");
        assert_eq!(value.content_text().as_deref(), Some("first"));
        assert_eq!(value.preceding_input_blocks(), [text("first"), image]);
        assert!(
            PromptValue::Text("/x".to_string())
                .preceding_input_blocks()
                .is_empty()
        );

        let value = PromptValue::Blocks(vec![text("  ")]);
        assert_eq!(value.input_string(), Some("  "));
        assert_eq!(value.content_text(), None);
        assert_eq!(PromptValue::Blocks(Vec::new()).content_text(), None);
        assert!(
            PromptValue::Blocks(Vec::new())
                .preceding_input_blocks()
                .is_empty()
        );
        // A last text block without a string `text` is still the text block
        // `inputString` reads (as `undefined`), so it is not preceding.
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let value =
            PromptValue::Blocks(vec![document.clone(), serde_json::json!({"type": "text"})]);
        assert_eq!(value.preceding_input_blocks(), [document]);
    }

    /// CC `processUserInput.ts:316-336`: each image block resized, a metadata
    /// text for each one whose size changed, every other block as it is.
    #[test]
    fn a_block_inputs_images_are_resized_with_their_metadata_like_official() {
        let image = |width, height| {
            serde_json::json!({"type": "image", "source": {"type": "base64",
                "media_type": "image/png",
                "data": crate::utils::image_resizer::png_base64(width, height)}})
        };
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let small = image(2, 2);
        let (blocks, texts) = normalize_input_blocks(vec![
            image(2500, 500),
            document.clone(),
            small.clone(),
            serde_json::json!({"type": "text", "text": "what are these"}),
        ])
        .unwrap();
        assert_eq!(
            texts,
            [
                "[Image: original 2500x500, displayed at 2000x400. Multiply coordinates by 1.25 to map to original image.]"
            ]
        );
        assert_eq!(blocks.len(), 4);
        assert_ne!(blocks[0], image(2500, 500));
        assert_eq!(blocks[1], document);
        assert_eq!(blocks[2], small);
        assert_eq!(blocks[3]["text"], "what are these");

        // A failed resize throws.
        assert!(normalize_input_blocks(vec![serde_json::json!({"type": "image"})]).is_err());
    }

    /// CC `processUserInput.ts:577-588`, `:591-605`: a plain prompt's
    /// metadata texts are one meta user message after the prompt's.
    #[test]
    fn a_prompts_image_metadata_is_a_meta_message_after_it_like_official() {
        let mut input = params("look");
        input.image_metadata_texts = vec!["[Image: a]".to_string(), "[Image: b]".to_string()];
        let result = process_user_input_base(input);
        assert_eq!(result.messages.len(), 2);
        assert_eq!(result.messages[0].uuid, "outer-layer");
        assert_ne!(result.messages[1].uuid, "outer-layer");
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::User { message } if matches!(
                message.content.as_slice(),
                [
                    crate::types::message::UserContent::MetaText(a),
                    crate::types::message::UserContent::MetaText(b),
                ] if a == "[Image: a]" && b == "[Image: b]"
            )
        ));
        // None, no message.
        assert_eq!(process_user_input_base(params("look")).messages.len(), 1);
    }

    /// CC `processUserInput.ts:533-550`: a block input whose last block is
    /// a command's text is that command, its other blocks lead the command's
    /// row (`precedingInputBlocks`), and the images' metadata message follows
    /// the command's messages.
    #[test]
    fn a_block_inputs_command_takes_its_preceding_blocks_like_official() {
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let mut input = params("unused");
        input.input = PromptValue::Blocks(vec![
            document.clone(),
            serde_json::json!({"type": "text", "text": "/does-not-exist"}),
        ]);
        input.image_metadata_texts = vec!["[Image: a]".to_string()];
        let result = process_user_input_base(input);

        assert!(!result.should_query);
        assert_eq!(
            result.result_text.as_deref(),
            Some("Unknown skill: does-not-exist")
        );
        let rows = result
            .messages
            .iter()
            .filter_map(|row| match &row.kind {
                RenderableMessageKind::User { message } => Some(message.content.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        // The caveat, the command's row, the metadata.
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert_eq!(
            rows[1],
            vec![
                crate::types::message::UserContent::RawBlock {
                    block: document,
                    is_meta: false,
                },
                crate::types::message::UserContent::Text(
                    "Unknown skill: does-not-exist".to_string().into()
                ),
            ]
        );
        assert_eq!(
            rows[2],
            vec![crate::types::message::UserContent::MetaText(
                "[Image: a]".to_string().into()
            )]
        );
    }

    /// The command's preceding text block keeps its other keys, as CC's block
    /// pushed as it is (`processUserInput.ts:318-344`); the command's own text
    /// is only a string to CC (`inputString`), its keys not on the row's new
    /// block (`prepareUserContent`, `messages.ts:538-541`).
    #[test]
    fn a_block_inputs_command_keeps_its_preceding_text_block_s_keys_like_official() {
        let keys = serde_json::json!({"cache_control": {"type": "ephemeral"}});
        let block = |text: &str| {
            let mut block = serde_json::json!({"type": "text", "text": text});
            block
                .as_object_mut()
                .unwrap()
                .extend(keys.as_object().unwrap().clone());
            block
        };
        let mut input = params("unused");
        input.input = PromptValue::Blocks(vec![block("before"), block("/does-not-exist")]);
        let result = process_user_input_base(input);

        let rows = result
            .messages
            .iter()
            .filter_map(|row| match &row.kind {
                RenderableMessageKind::User { message } => Some(message.content.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows[1],
            vec![
                crate::types::message::UserContent::Text(
                    crate::types::message::TextBlockParam::with_block_keys(
                        "before".to_string(),
                        block("before").as_object().unwrap()
                    )
                ),
                crate::types::message::UserContent::Text(
                    "Unknown skill: does-not-exist".to_string().into()
                ),
            ],
            "{rows:?}"
        );
    }

    #[test]
    fn skip_slash_commands_keeps_bridge_input_as_text() {
        let mut input = params("/plain-text");
        input.skip_slash_commands = true;
        let result = process_user_input_base(input);
        assert!(result.should_query);
        assert!(matches!(
            &result.messages[0].kind,
            RenderableMessageKind::User { message }
                if matches!(message.first_content_block(), Some(crate::types::message::UserContent::Text(text)) if text == "/plain-text")
        ));
    }

    /// CC returns local-command results untouched at `processUserInput.ts:171-173`,
    /// before the hook loop. A `should_query == false` dispatch must therefore
    /// come back byte-identical from the outer layer.
    #[tokio::test(flavor = "current_thread")]
    async fn outer_layer_returns_non_querying_dispatch_untouched_like_official() {
        let base = process_user_input_base(params("/cost"));
        assert!(!base.should_query, "unknown command must not query");

        let outer = process_user_input(params("/cost")).await;

        assert_eq!(outer.should_query, base.should_query);
        assert_eq!(outer.messages.len(), base.messages.len());
        assert_eq!(outer.local_action, base.local_action);
    }

    /// With no `UserPromptSubmit` hook configured, CC's generator returns before
    /// yielding anything (`hooks.ts:3837`), so the outer layer is a pass-through.
    /// The Rust executor short-circuits on an empty match set the same way.
    #[tokio::test(flavor = "current_thread")]
    async fn outer_layer_is_a_pass_through_when_no_hook_is_configured() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();

        let base = process_user_input_base(params("hello"));
        assert!(base.should_query, "a plain prompt must query");

        let outer = process_user_input(params("hello")).await;

        assert!(outer.should_query);
        assert_eq!(
            outer.messages.len(),
            base.messages.len(),
            "no hook configured means nothing is appended"
        );
        // Compare the payload, not the whole row: the two dispatches mint
        // independent timestamps.
        let RenderableMessageKind::User { message } = &outer.messages[0].kind else {
            panic!("the submitted prompt must still lead the result");
        };
        assert_eq!(
            message.content,
            vec![crate::types::message::UserContent::Text(
                "hello".to_string().into()
            )]
        );
    }

    /// CC's `hasHookForEvent` (`hooks.ts:1591`) counts
    /// `appState.sessionHooks.get(sessionId)` as a third source alongside the
    /// settings snapshot and the registered plugin hooks, and the session id is
    /// `toolUseContext.agentId ?? getSessionId()` (`:3836`). A hook registered
    /// for this turn's agent must therefore run.
    #[tokio::test(flavor = "current_thread")]
    async fn session_scoped_hooks_reach_the_prompt_submit_loop_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();

        let session = "process-user-input-session";
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand {
                command: r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"from the session hook"}}'"#
                    .to_string(),
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status: None,
                once: None,
                is_async: None,
                async_rewake: None,
            },
        );

        let mut with_agent = params("hello");
        with_agent.tool_use_context.agent_id = Some(session.to_string());
        let result = process_user_input(with_agent).await;

        crate::utils::hooks::session_hooks::clear_all_session_hooks();

        let attached = result.messages.iter().any(|message| {
            matches!(
                &message.kind,
                RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::HookAdditionalContext { content, .. },
                ) if content.iter().any(|entry| entry == "from the session hook")
            )
        });
        assert!(
            attached,
            "a session-scoped UserPromptSubmit hook must reach the loop; got {:?}",
            result.messages
        );
    }

    /// CC `processUserInput.ts:180`, `:202`: for a block input the hooks get
    /// `getContentText(input)` — the text blocks joined and trimmed — and a
    /// blocking message quotes `${input}`, the array as JS prints it.
    #[tokio::test(flavor = "current_thread")]
    async fn a_block_inputs_hook_input_and_blocking_quote_like_official() {
        // The hook config load starts the plugin cache on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let captured =
            std::env::temp_dir().join(format!("prompt-hook-input-{}.json", uuid::Uuid::new_v4()));
        let session = "process-user-input-blocks";
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand {
                command: format!("cat > '{}'; echo nope >&2; exit 2", captured.display()),
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status: None,
                once: None,
                is_async: None,
                async_rewake: None,
            },
        );

        let mut input = params("unused");
        input.input = PromptValue::Blocks(vec![
            serde_json::json!({"type": "document",
                "source": {"type": "url", "url": "https://e.invalid/a.pdf"}}),
            serde_json::json!({"type": "text", "text": " describe it "}),
        ]);
        input.tool_use_context.agent_id = Some(session.to_string());
        let result = process_user_input(input).await;
        crate::utils::hooks::session_hooks::clear_all_session_hooks();

        let hook_input: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&captured).unwrap()).unwrap();
        let _ = std::fs::remove_file(&captured);
        assert_eq!(hook_input["prompt"], "describe it");
        assert!(!result.should_query);
        assert!(
            matches!(
                &result.messages[..],
                [message] if matches!(
                    &message.kind,
                    RenderableMessageKind::System(SystemMessage::Informational { content, .. })
                        if content.ends_with("\n\nOriginal prompt: [object Object],[object Object]")
                )
            ),
            "{:?}",
            result.messages
        );
    }

    /// JS `${value}`: a string as it is, an array's elements joined with
    /// `,` — an object `[object Object]`, a string itself, `null` empty.
    #[test]
    fn a_prompt_value_prints_as_js_does() {
        assert_eq!(PromptValue::Text("hi".to_string()).to_js_string(), "hi");
        assert_eq!(PromptValue::Blocks(Vec::new()).to_js_string(), "");
        assert_eq!(
            PromptValue::Blocks(vec![
                serde_json::json!({"type": "text", "text": "a"}),
                serde_json::json!("b"),
                serde_json::Value::Null,
                serde_json::json!(["c", "d"]),
            ])
            .to_js_string(),
            "[object Object],b,,c,d"
        );
    }
}
