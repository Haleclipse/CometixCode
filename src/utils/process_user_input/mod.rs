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

/// The images pasted into an input, as [`process_pasted_images`] makes them:
/// CC `processUserInput.ts:351-419`'s `imageContentBlocks`, `imagePasteIds`
/// and their part of `imageMetadataTexts`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PastedImages {
    pub content_blocks: Vec<crate::types::message::UserContent>,
    pub paste_ids: Vec<u32>,
    pub metadata_texts: Vec<String>,
}

/// Maps to: CC `processUserInput.ts:351-419`: each pasted image is stored
/// (`storeImages`), so its metadata text can tell the model where the file
/// is, and resized as the API needs it. CC does this at the top of
/// `processUserInputBase`; the port's callers hold the pasted contents, so
/// they do it first and hand the three in, and nothing observable comes
/// between the two. `Err` is a resize that failed, which rejects
/// `processUserInput`.
///
/// Decoding and storing run on a thread of their own, off the render loop,
/// in the caller's async context (PORTING A5).
pub async fn process_pasted_images(
    pasted_contents: &std::collections::BTreeMap<
        usize,
        crate::components::prompt_input::input_paste::PastedContent,
    >,
) -> Result<PastedImages, String> {
    use crate::components::prompt_input::input_paste::PastedContent;
    if !pasted_contents
        .values()
        .any(|content| matches!(content, PastedContent::Image { .. }))
    {
        return Ok(PastedImages::default());
    }
    let pasted_contents = pasted_contents.clone();
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let (done, processed) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = done
            .send(async_context.sync_scope(|| process_pasted_images_blocking(&pasted_contents)));
    });
    processed
        .await
        .unwrap_or_else(|_| Err("The pasted image worker ended without a result".to_string()))
}

fn process_pasted_images_blocking(
    pasted_contents: &std::collections::BTreeMap<
        usize,
        crate::components::prompt_input::input_paste::PastedContent,
    >,
) -> Result<PastedImages, String> {
    use crate::components::prompt_input::input_paste::PastedContent;
    // `storeImages` (`imageStore.ts:84-99`).
    let stored_paths = pasted_contents
        .values()
        .filter_map(|content| {
            let PastedContent::Image {
                id,
                media_type,
                data,
                ..
            } = content
            else {
                return None;
            };
            let path = crate::utils::image_store::store_image(
                &crate::utils::image_store::PastedImageContent {
                    id: *id as u64,
                    media_type: media_type.clone(),
                    data: data.clone(),
                },
            )?;
            Some((*id, path.to_string_lossy().into_owned()))
        })
        .collect::<std::collections::HashMap<_, _>>();
    let mut images = PastedImages::default();
    for content in pasted_contents.values() {
        let PastedContent::Image {
            id,
            media_type,
            data,
            dimensions,
            source_path,
            ..
        } = content
        else {
            continue;
        };
        // `isValidImagePaste` (`textInputTypes.ts:367-369`).
        let Some(data) = data.as_deref().filter(|data| !data.is_empty()) else {
            continue;
        };
        let (block, resized_dimensions) =
            crate::utils::image_resizer::maybe_resize_and_downsample_image_block(
                pasted_image_block(media_type.as_deref(), data),
            )
            .map_err(|error| error.to_string())?;
        let source_path = source_path
            .clone()
            .or_else(|| stored_paths.get(id).cloned())
            .filter(|path| !path.is_empty());
        // The resized dimensions, else those the paste came with, else the
        // path alone.
        let text = match resized_dimensions.as_ref().or(dimensions.as_ref()) {
            Some(dimensions) => crate::utils::image_resizer::create_image_metadata_text(
                dimensions,
                source_path.as_deref(),
            ),
            None => source_path.map(|path| format!("[Image source: {path}]")),
        };
        images.metadata_texts.extend(text);
        images
            .content_blocks
            .push(crate::types::message::UserContent::from_image_block(
                block, false,
            ));
        images.paste_ids.extend(u32::try_from(*id));
    }
    Ok(images)
}

/// CC `imageBlock` of a pasted image (`processUserInput.ts:368-376`,
/// `attachments.ts:1115-1123`): `mediaType || 'image/png'`.
pub(crate) fn pasted_image_block(media_type: Option<&str>, data: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media_type
                .filter(|media_type| !media_type.is_empty())
                .unwrap_or("image/png"),
            "data": data,
        },
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessUserInputParams {
    pub input: PromptValue,
    /// CC `imageMetadataTexts` (`processUserInput.ts:303-327`, `:391-417`):
    /// what [`normalize_input_blocks`] returned for a block input's images,
    /// or [`process_pasted_images`] for the pasted ones, which
    /// [`add_image_metadata_message`] turns into a meta message after the
    /// input's messages — a slash command's (`:550`) or a plain prompt's
    /// (`:577-588`). An MCP prompt command and a `!` command (`:519-528`) do
    /// not come through here; their callers add it themselves.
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
    /// Maps to CC `processUserInput`'s `ideSelection`, which the input's
    /// attachments include.
    pub ide_selection: Option<crate::hooks::use_ide_selection::IdeSelection>,
    /// Maps to CC `processUserInput`'s `querySource`, handed to the input's
    /// attachments.
    pub query_source: QuerySource,
    /// Maps to CC `processUserInput`'s `skipAttachments`: the commands after
    /// the first of a turn do not repeat its attachments
    /// (`handlePromptSubmit.ts:495`).
    pub skip_attachments: bool,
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

/// Maps to: CC `processUserInput.ts:272` `MAX_HOOK_OUTPUT_LENGTH`.
const MAX_HOOK_OUTPUT_LENGTH: usize = 10_000;

/// Maps to: CC `processUserInput.ts:274-280` `applyTruncation`.
fn apply_truncation(content: &str) -> String {
    // CC's `content.length` counts UTF-16 code units, so astral characters
    // count twice toward the limit.
    if content.encode_utf16().count() > MAX_HOOK_OUTPUT_LENGTH {
        // `substring(0, MAX)` may split a surrogate pair; a Rust string cannot
        // hold the lone half, so the cut is the last char boundary at or below
        // that unit.
        let mut units = 0;
        let end = content
            .char_indices()
            .find_map(|(index, ch)| {
                units += ch.len_utf16();
                (units > MAX_HOOK_OUTPUT_LENGTH).then_some(index)
            })
            .unwrap_or(content.len());
        format!(
            "{}… [output truncated - exceeded {MAX_HOOK_OUTPUT_LENGTH} characters]",
            &content[..end]
        )
    } else {
        content.to_string()
    }
}

/// Folds `UserPromptSubmit` hook results into the submission.
///
/// Maps to: CC `processUserInput.ts:180-262` — the loop that runs after
/// `processUserInputBase` and only when `shouldQuery` is still true (`:174-176`
/// returns local-command results untouched).
///
/// The four outcomes, in CC's order:
/// 1. `blockingError` — REPLACE the messages with one system warning that
///    quotes the original prompt, and stop. The user's own row is erased:
///    the hook rejected the submission, so nothing should reach the model.
/// 2. `preventContinuation` — APPEND a plain user message and stop, keeping
///    the original prompt in context (CC's comment at `:211-212`).
/// 3. `additionalContexts` — append one `hook_additional_context` attachment.
/// 4. a hook message — append it; `hook_success` gets truncated content and is
///    dropped when it has none.
///
/// The results are `executeHooks`' aggregated yields, in its order, so a JSON
/// `systemMessage` arrives as a `hook_system_message` message (`hooks.ts:2772`)
/// and a hook that both stops and blocks is seen stopping first (`:2744-2760`).
///
/// Consumed by [`process_user_input`], which owns *when* this runs.
pub fn apply_user_prompt_submit_hook_results(
    result: &mut ProcessUserInputBaseResult,
    original_prompt: &str,
    hook_results: &[crate::services::hooks::AggregatedHookResult],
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
            // A truthiness test (`:214`): an empty reason is none.
            let message = match hook_result.stop_reason.as_ref().filter(|r| !r.is_empty()) {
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

        if let Some(additional_contexts) = hook_result
            .additional_contexts
            .as_ref()
            .filter(|contexts| !contexts.is_empty())
        {
            result.messages.push(RenderableMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                kind: crate::types::message::RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::HookAdditionalContext {
                        content: additional_contexts
                            .iter()
                            .map(|context| apply_truncation(context))
                            .collect(),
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
/// returns local-command results untouched at `:174-176`. `Err` is the
/// rejection a hook batch that throws leaves `processUserInput` with (CC's
/// `error.message`), for the caller to handle as CC's does.
pub async fn process_user_input(
    mut params: ProcessUserInputParams,
) -> Result<ProcessUserInputBaseResult, String> {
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
    // CC `hooks.ts:3850`: the hooks run under `toolUseContext.abortController`.
    // CC hands the hooks the same `context` the input was processed with.
    // They are given no `messages`, so the history is set aside for the copy.
    let history = std::mem::take(&mut params.tool_use_context.messages);
    let tool_use_context = params.tool_use_context.clone();
    params.tool_use_context.messages = history;

    let result = process_user_input_base(params).await;
    continue_processed_user_input(
        result,
        &hook_input,
        &quoted_input,
        permission_mode,
        &session_id,
        &tool_use_context,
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
/// string. `tool_use_context` is the turn's: CC's hooks run under its abort
/// signal (`hooks.ts:3850`), and prompt hooks query with it. `Err` as for
/// [`process_user_input`].
pub(crate) async fn continue_processed_user_input(
    mut result: ProcessUserInputBaseResult,
    hook_input: &str,
    quoted_input: &str,
    permission_mode: &str,
    session_id: &str,
    tool_use_context: &crate::tool::ToolUseContext,
) -> Result<ProcessUserInputBaseResult, String> {
    if !result.should_query {
        return Ok(result);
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
        Some(&tool_use_context.abort_controller),
        Some(tool_use_context),
    )
    .await;
    apply_user_prompt_submit_hook_results(&mut result, quoted_input, &hook_results);
    // CC's loop (`processUserInput.ts:182-224`) returns at a block or a stop
    // before it reaches the throw a batch then ends with. Past them it has no
    // catch, so the throw rejects `processUserInput`, with nothing logged.
    if result.should_query
        && let Some(thrown) = hook_results.thrown
    {
        return Err(thrown);
    }
    Ok(result)
}

/// Maps to: CC `toArray(getAttachmentMessages(input, context, ideSelection,
/// [], messages, querySource))`, as `processUserInputBase` awaits it
/// (`processUserInput.ts:501-513`) and as a prompt command does
/// (`processSlashCommand.tsx:1222-1235`). `messages` is `context`'s own: each
/// caller of `processUserInput` hands it the array its context holds.
///
/// The pass reads files and loads the commands, which waits for the plugin
/// readers (PORTING A4), so it runs off its caller's executor — the REPL's
/// render loop, print's, or a tool call's. It has a single-threaded runtime
/// of its own:
/// what it runs at once keeps CC's order of starting and yielding, and the
/// tasks it spawns see its caller's async context (A5).
pub(crate) async fn get_input_attachment_messages(
    input: String,
    context: &crate::tool::ToolUseContext,
    ide_selection: Option<crate::hooks::use_ide_selection::IdeSelection>,
    query_source: QuerySource,
) -> Vec<RenderableMessage> {
    let mut context = context.clone();
    // The history stays out of the copies of the context the pass makes for
    // each attachment.
    let messages = std::mem::take(&mut context.messages);
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let (done, attachments) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
                    "Failed to start the attachment runtime: {error}"
                )));
                return;
            }
        };
        let _ = done.send(async_context.sync_scope(|| {
            runtime.block_on(async move {
                crate::utils::attachments::get_submitted_input_attachments(
                    &input,
                    &mut context,
                    ide_selection.as_ref(),
                    &messages,
                    &query_source,
                )
                .await
            })
        }));
    });
    attachments
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|message| match message {
            crate::types::message::Message::Attachment(message) => Some(RenderableMessage {
                uuid: message.uuid,
                kind: crate::types::message::RenderableMessageKind::Attachment(message.attachment),
            }),
            _ => None,
        })
        .collect()
}

/// Maps to: CC `processUserInput.ts:281-589` `processUserInputBase(...)` — the
/// dispatch half, with no hook awareness. Callers that submit on a user's
/// behalf want [`process_user_input`] instead. A `!` command does not come
/// here: the REPL, which renders its progress, awaits its attachments
/// ([`get_input_attachment_messages`]) and its shell call itself
/// (`:516-528`, [`process_bash_command`]).
pub async fn process_user_input_base(params: ProcessUserInputParams) -> ProcessUserInputBaseResult {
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
            let preceding_input_blocks = crate::utils::conversation::user_content_from_input_blocks(
                params.input.preceding_input_blocks().iter().cloned(),
            );
            let leading_blocks = params.image_content_blocks.len() + preceding_input_blocks.len();
            let mut result = process_slash_command::process_slash_command_with_context(
                input_string.as_deref().unwrap_or_default(),
                params.uuid,
                params.commands.as_slice(),
                &params.tool_use_context,
                params.image_content_blocks,
                preceding_input_blocks,
            );
            if let Some(SlashCommandAction::ForkedSlashCommand {
                command_name,
                display_name,
                args,
                skill,
                preceding_input_blocks,
            }) = result.local_action.clone()
            {
                let mut forked = process_slash_command::execute_forked_slash_command(
                    &command_name,
                    &display_name,
                    &args,
                    &skill,
                    &params.tool_use_context,
                    preceding_input_blocks,
                )
                .await;
                // `processSlashCommand.tsx:675-681`: the dispatch had no
                // messages to put the caveat before.
                process_slash_command::prepend_local_command_caveat(&mut forked);
                forked
            } else {
                // The input itself has no attachments then (`:495-499`); a
                // prompt command reads its own, `skipAttachments` or not.
                process_slash_command::add_prompt_command_attachments(
                    &mut result,
                    leading_blocks,
                    &params.tool_use_context,
                )
                .await;
                result
            }
        }
        ProcessInputMode::Prompt => {
            // CC `processUserInput` reads
            // `appState.toolPermissionContext.mode` on entry
            // (`processUserInput.ts:151,165`) and threads it into
            // `processTextPrompt`.
            let permission_mode = params
                .tool_use_context
                .get_app_state()
                .tool_permission_context
                .mode;
            let attachment_messages = match input_string {
                Some(input) if !params.skip_attachments => {
                    get_input_attachment_messages(
                        input,
                        &params.tool_use_context,
                        params.ide_selection,
                        params.query_source,
                    )
                    .await
                }
                _ => Vec::new(),
            };
            process_text_prompt::process_text_prompt(
                params.input,
                params.uuid,
                Some(permission_mode),
                params.image_content_blocks,
                params.image_paste_ids,
                attachment_messages,
                params.is_meta,
            )
        }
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

    /// CC `processUserInput.ts:536`: only input that starts with `/` is a
    /// slash command; a leading space makes it a prompt.
    #[test]
    fn slash_input_is_tested_as_given_like_official() {
        let result = futures::executor::block_on(process_user_input_base(params(" /cost")));
        assert!(result.should_query);
        assert_eq!(result.result_text, None);
    }

    #[test]
    fn process_user_input_uses_launch_command_snapshot_instead_of_global_registry() {
        // A registered command whose name is no path under `/` (which would
        // make it a prompt, `processSlashCommand.tsx:430-436`).
        let result = futures::executor::block_on(process_user_input_base(params("/cost")));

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
            ide_selection: None,
            query_source: QuerySource::Prompt,
            skip_attachments: false,
        }
    }

    /// CC `processUserInput.ts:501-513` and `processTextPrompt.ts:97`: what a
    /// prompt mentions follows its message. A prompt command's expanded
    /// prompt is read instead, over all its text blocks, and what it mentions
    /// goes before `command_permissions` (`processSlashCommand.tsx:1222-1252`).
    /// The mention resolves against the cwd state after a `cd`.
    #[test]
    fn a_mentioned_file_is_placed_among_the_inputs_messages_like_official() {
        use crate::types::message::UserContent;
        let root = std::env::temp_dir().join(format!(
            "cometix-input-at-mention-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("note.txt"), "alpha\nbeta\n").unwrap();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(
            crate::bootstrap::state::get_original_cwd(),
        );
        crate::bootstrap::state::set_cwd_state(&root);
        let is_the_file = |row: &RenderableMessage| {
            matches!(&row.kind, RenderableMessageKind::Attachment(attachment)
                if attachment.wire_type() == "file"
                    && attachment.to_wire()["content"]["file"]["content"] == "beta"
                    && attachment.to_wire()["content"]["file"]["startLine"] == 2)
        };

        let prompt =
            futures::executor::block_on(process_user_input_base(params("inspect @note.txt#L2")));

        let commands = crate::commands::declared_commands_for_tests();
        let init = crate::commands::find_command("init", &commands).unwrap();
        let mut command = process_slash_command::prompt_slash_command_messages(
            init,
            "",
            vec![
                UserContent::Text("inspect @note.txt#L2".into()),
                UserContent::Text("keep the reference from the first text block".into()),
            ],
            vec![UserContent::Image {
                media_type: "image/png".into(),
                data: "aW1hZ2U=".into(),
            }],
            Vec::new(),
            Some("command".to_string()),
        );
        futures::executor::block_on(process_slash_command::add_prompt_command_attachments(
            &mut command,
            1,
            &crate::tool::ToolUseContext::default(),
        ));
        let _ = std::fs::remove_dir_all(root);

        assert_eq!(prompt.messages[0].uuid, "outer-layer");
        assert!(is_the_file(&prompt.messages[1]), "{:?}", prompt.messages);
        assert_eq!(command.messages[0].uuid, "command");
        assert!(is_the_file(&command.messages[2]), "{:?}", command.messages);
        assert!(matches!(
            &command.messages.last().unwrap().kind,
            RenderableMessageKind::Attachment(
                crate::utils::attachments::Attachment::CommandPermissions { .. }
            )
        ));
    }

    /// A Skill an agent with its own `cwd` invoked: a mention in the expanded
    /// prompt resolves with `expandPath` against `getCwd()`, the agent's
    /// override (`AgentTool.tsx:913-917`), while the main thread's cwd state
    /// stays elsewhere. The pass has a thread of its own, which the override
    /// goes with (PORTING A5).
    #[test]
    fn the_attachment_pass_of_an_agent_resolves_mentions_in_its_directory() {
        let root = std::env::temp_dir().join(format!(
            "cometix-agent-attachment-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("reference.txt"), "agent skill reference\n").unwrap();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(
            crate::bootstrap::state::get_original_cwd(),
        );
        let agent_id = format!("agent-attachment-{}", uuid::Uuid::new_v4().simple());
        let _registration = crate::utils::cwd::register_agent_cwd(&agent_id, Some(&root), None);
        let context = crate::tool::ToolUseContext::default().with_agent_id(Some(agent_id));

        let attachments = crate::utils::cwd::CWD_OVERRIDE.sync_scope(root.clone(), || {
            futures::executor::block_on(get_input_attachment_messages(
                "Follow the guidance in @reference.txt".to_string(),
                &context,
                None,
                QuerySource::Prompt,
            ))
        });
        let _ = std::fs::remove_dir_all(&root);

        assert!(
            attachments.iter().any(|row| matches!(
                &row.kind,
                RenderableMessageKind::Attachment(attachment)
                    if attachment.wire_type() == "file"
                        && attachment.to_wire()["content"]["file"]["content"]
                            == "agent skill reference\n"
            )),
            "{attachments:?}"
        );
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
        let result = futures::executor::block_on(process_user_input_base(input));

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
        let result = futures::executor::block_on(process_user_input_base(input));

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
            crate::services::hooks::HookCommand::Command(
                crate::services::hooks::BashCommandHook {
                    command: r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"from the session hook"}}'"#
                        .to_string(),
                    shell: None,
                    timeout: Some(5.0),
                    condition: None,
                    status_message: None,
                    once: None,
                    is_async: None,
                    async_rewake: None,
                },
            ),
        );

        let mut with_agent = params("hello");
        with_agent.tool_use_context.agent_id = Some(session.to_string());
        let result = process_user_input(with_agent)
            .await
            .expect("no hook batch throws");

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
            crate::services::hooks::HookCommand::Command(crate::services::hooks::BashCommandHook {
                command: format!("cat > '{}'; echo nope >&2; exit 2", captured.display()),
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status_message: None,
                once: None,
                is_async: None,
                async_rewake: None,
            }),
        );

        let mut input = params("unused");
        input.input = PromptValue::Blocks(vec![
            serde_json::json!({"type": "document",
                "source": {"type": "url", "url": "https://e.invalid/a.pdf"}}),
            serde_json::json!({"type": "text", "text": " describe it "}),
        ]);
        input.tool_use_context.agent_id = Some(session.to_string());
        let result = process_user_input(input)
            .await
            .expect("no hook batch throws");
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

    /// Runs `process_user_input("hello")` with one session-scoped
    /// UserPromptSubmit hook running `command`.
    async fn submit_with_prompt_hook(session: &str, command: String) -> ProcessUserInputBaseResult {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand::Command(crate::services::hooks::BashCommandHook {
                command,
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status_message: None,
                once: None,
                is_async: None,
                async_rewake: None,
            }),
        );
        let mut input = params("hello");
        input.tool_use_context.agent_id = Some(session.to_string());
        let result = process_user_input(input)
            .await
            .expect("no hook batch throws");
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        result
    }

    fn user_texts(messages: &[RenderableMessage]) -> Vec<String> {
        messages
            .iter()
            .filter_map(|message| match &message.kind {
                RenderableMessageKind::User { message } => Some(
                    message
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            crate::types::message::UserContent::Text(text) => {
                                Some(text.text.clone())
                            }
                            _ => None,
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect()
    }

    /// CC `hooks.ts:2499-2614`, `:2647-2666`: a command hook's stdout is
    /// parsed whatever its exit code, and a JSON `decision: "block"` blocks
    /// by itself — exit 1 does not let the prompt through, and exit 2 does
    /// not add the plain-output `[<command>]: <stderr>` block. CC
    /// `processUserInput.ts:194-208` then erases the prompt behind one
    /// warning.
    #[tokio::test(flavor = "current_thread")]
    async fn a_json_block_blocks_whatever_the_exit_code_like_official() {
        for code in [1, 2] {
            let result = submit_with_prompt_hook(
                "process-user-input-json-block",
                format!(r#"printf '%s' '{{"decision":"block","reason":"r"}}'; exit {code}"#),
            )
            .await;

            assert!(!result.should_query, "exit {code}");
            assert!(
                matches!(
                    &result.messages[..],
                    [message] if matches!(
                        &message.kind,
                        RenderableMessageKind::System(SystemMessage::Informational {
                            content,
                            level: crate::types::message::SystemMessageLevel::Warning,
                            ..
                        }) if content
                            == "UserPromptSubmit operation blocked by hook:\nr\n\nOriginal prompt: hello"
                    )
                ),
                "exit {code}: {:?}",
                result.messages
            );
        }
    }

    /// CC `hooks.ts:2772`: a JSON `systemMessage` is yielded as a
    /// `hook_system_message` attachment, which `processUserInput.ts:254-256`
    /// keeps as it is — not a plain system notice.
    #[tokio::test(flavor = "current_thread")]
    async fn a_system_message_arrives_as_a_hook_system_message_like_official() {
        let result = submit_with_prompt_hook(
            "process-user-input-system-message",
            r#"printf '%s' '{"systemMessage":"s"}'"#.to_string(),
        )
        .await;

        assert!(result.should_query);
        assert!(
            result.messages.iter().any(|message| matches!(
                &message.kind,
                RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::HookSystemMessage {
                        content,
                        hook_name,
                        hook_event,
                        ..
                    },
                ) if content == "s"
                    && hook_name == "UserPromptSubmit"
                    && hook_event == "UserPromptSubmit"
            )),
            "{:?}",
            result.messages
        );
        assert!(
            !result.messages.iter().any(|message| matches!(
                &message.kind,
                RenderableMessageKind::System(SystemMessage::Informational { content, .. })
                    if content == "s"
            )),
            "{:?}",
            result.messages
        );
    }

    /// CC `hooks.ts:2744-2760` yields a hook's `preventContinuation` before
    /// its `blockingError`, so `processUserInput.ts:211-224` takes the stop
    /// branch: the prompt stays and `Operation stopped by hook: x` follows.
    #[tokio::test(flavor = "current_thread")]
    async fn a_hook_that_stops_and_blocks_stops_first_like_official() {
        let result = submit_with_prompt_hook(
            "process-user-input-stop-and-block",
            r#"printf '%s' '{"continue":false,"stopReason":"x","decision":"block","reason":"r"}'"#
                .to_string(),
        )
        .await;

        assert!(!result.should_query);
        assert_eq!(
            user_texts(&result.messages),
            vec![
                "hello".to_string(),
                "Operation stopped by hook: x".to_string()
            ]
        );
        assert!(
            !result.messages.iter().any(|message| matches!(
                &message.kind,
                RenderableMessageKind::System(SystemMessage::Informational { content, .. })
                    if content.contains("blocked by hook")
            )),
            "{:?}",
            result.messages
        );
    }

    /// CC `processUserInput.ts:274-279`: `content.length` and
    /// `substring(0, 10000)` count UTF-16 units. A Rust string cannot hold the
    /// lone high surrogate CC's cut can leave, so the cut is the last char
    /// boundary at or below 10000 units.
    #[test]
    fn truncation_counts_utf16_units_like_official() {
        let suffix = "… [output truncated - exceeded 10000 characters]";
        let exact = "😀".repeat(5_000);
        assert_eq!(apply_truncation(&exact), exact);
        assert_eq!(
            apply_truncation(&"😀".repeat(6_000)),
            format!("{}{suffix}", "😀".repeat(5_000))
        );
        assert_eq!(
            apply_truncation(&format!("a{}", "😀".repeat(6_000))),
            format!("a{}{suffix}", "😀".repeat(4_999))
        );
    }

    /// CC `processUserInput.ts:226-236`: each `additionalContext` goes through
    /// `applyTruncation` — 6000 emoji (12000 UTF-16 units) keep 5000.
    #[tokio::test(flavor = "current_thread")]
    async fn additional_context_is_truncated_by_utf16_units_like_official() {
        let context = "😀".repeat(6_000);
        let output =
            std::env::temp_dir().join(format!("prompt-hook-context-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(
            &output,
            serde_json::json!({"hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": context,
            }})
            .to_string(),
        )
        .unwrap();

        let result = submit_with_prompt_hook(
            "process-user-input-long-context",
            format!("cat '{}'", output.display()),
        )
        .await;
        let _ = std::fs::remove_file(&output);

        let contents = result
            .messages
            .iter()
            .find_map(|message| match &message.kind {
                RenderableMessageKind::Attachment(
                    crate::utils::attachments::Attachment::HookAdditionalContext {
                        content, ..
                    },
                ) => Some(content.clone()),
                _ => None,
            })
            .expect("a hook_additional_context attachment");
        assert_eq!(
            contents,
            vec![format!(
                "{}… [output truncated - exceeded 10000 characters]",
                "😀".repeat(5_000)
            )]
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
