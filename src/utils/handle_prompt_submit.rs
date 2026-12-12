//! Prompt submit coordinator.
//! Maps to official `utils/handlePromptSubmit.ts`: parse/normalize submitted
//! input, call `process_user_input`, and, when appropriate, hand the resulting
//! messages to `query`. In upstream this function also owns queuing, paste
//! expansion, immediate local command UI handling, and abort/query guards. The
//! Rust port returns typed local actions so `screens::repl` can keep UI state
//! ownership while slash command parsing lives in the official pipeline seam.

use super::process_user_input::process_slash_command::SlashCommandAction;
#[cfg(test)]
use super::process_user_input::process_slash_command::SlashCommandInvocation;
use super::process_user_input::{
    ProcessInputMode, ProcessUserInputBaseResult, ProcessUserInputParams, process_user_input,
};
use crate::commands::Command;
#[cfg(test)]
use crate::query::deps::QueryDeps;
#[cfg(test)]
use crate::query::query;
use crate::query::{PendingQueryMessage, QueryParams};
use crate::tool::ToolPermissionContext;
use crate::types::message::RenderableMessage;
use crate::utils::token_budget::parse_token_budget;
use std::sync::Arc;
use uuid::Uuid;

/// Maps to CC `handlePromptSubmit`'s `queryGuard` gate after the immediate
/// `local-jsx` branch.  Only prompt and bash submissions are queueable while a
/// turn is active; local commands that are not immediate are intentionally
/// treated as prompt input and therefore follow the same queue path.
pub fn should_queue_submitted_input(
    mode: &str,
    query_guard_active: bool,
    external_loading: bool,
    immediate_local_ui: bool,
) -> bool {
    (query_guard_active || external_loading)
        && !immediate_local_ui
        && matches!(mode, "prompt" | "bash")
}

/// Maps to CC `processSlashCommand`'s command lookup immediately before the
/// `queryGuard.isActive` branch.  Keeping this predicate in the submit owner
/// prevents the REPL from redispatching an active `local-jsx` command merely to
/// discover that it should run now.
pub fn is_immediate_local_ui_submission(
    input: &str,
    commands: &[Command],
    query_guard_active: bool,
    from_keybinding: bool,
) -> bool {
    if !query_guard_active {
        return false;
    }
    let Some(parsed) = crate::utils::slash_command_parsing::parse_slash_command(input) else {
        return false;
    };
    crate::commands::find_command(&parsed.name, commands).is_some_and(|command| {
        command.kind == crate::commands::CommandKind::LocalUi
            && (command.immediate || from_keybinding)
    })
}

/// Maps to CC `handlePromptSubmit.ts`'s `enqueue` payload construction.  Bash
/// mode stores the command without its leading `!`; the queue consumer owns
/// execution mode and therefore must not parse the presentation prefix again.
pub fn queued_command_for_submission(
    input: &str,
    pre_expansion_value: &str,
    pasted_contents: std::collections::BTreeMap<
        usize,
        crate::components::prompt_input::input_paste::PastedContent,
    >,
    mode: &str,
) -> Option<crate::utils::message_queue_manager::QueuedCommand> {
    use crate::utils::string_utils::JsTrim;
    let strip_bash_prefix = |text: &str| {
        if mode == "bash" {
            text.js_trim_start()
                .strip_prefix('!')
                .unwrap_or_default()
                .to_string()
        } else {
            text.to_string()
        }
    };
    let mut command =
        crate::utils::message_queue_manager::QueuedCommand::new(strip_bash_prefix(input), mode);
    command.pre_expansion_value = Some(strip_bash_prefix(pre_expansion_value));
    command.pasted_contents = pasted_contents;
    command.uuid = Some(Uuid::new_v4().to_string());
    let command = queued_command_for_enqueue(command);
    (!command.value.is_empty()).then_some(command)
}

/// Maps to CC `handlePromptSubmit.ts:336-343`: the `enqueue` payload of an
/// input already shaped as a queued command (`:359-366`) — the value and the
/// raw input trimmed (`String.prototype.trim`), and the pasted contents kept
/// only for valid images. CC keeps the whole map when any image is valid; text
/// references were already expanded into `value`, and retaining those entries
/// would make the queue look as though it still had live paste chips after the
/// input was cleared.
pub fn queued_command_for_enqueue(
    mut command: crate::utils::message_queue_manager::QueuedCommand,
) -> crate::utils::message_queue_manager::QueuedCommand {
    use crate::utils::string_utils::JsTrim;
    command.value = command.value.js_trim().to_string();
    command.pre_expansion_value = command
        .pre_expansion_value
        .map(|value| value.js_trim().to_string());
    command.pasted_contents = std::mem::take(&mut command.pasted_contents)
        .into_iter()
        .filter(|(_, content)| is_valid_image_paste(content))
        .collect();
    command
}

/// Maps to CC `handlePromptSubmit.ts:453-464`, `executeUserInput`'s turn
/// workload: the commands' workload when every one of them carries the same
/// one, so a cron prompt the queue processor batched with a prompt someone
/// typed — a human waiting — leaves the turn untagged. The turn then runs in
/// it (`runWithWorkload`, `:472`).
pub fn turn_workload(
    commands: &[crate::utils::message_queue_manager::QueuedCommand],
) -> Option<String> {
    let first = commands.first()?.workload.as_ref()?;
    commands
        .iter()
        .all(|command| command.workload.as_ref() == Some(first))
        .then(|| first.clone())
}

/// Maps to CC `REPL.tsx:3903-3907`: a turn's token budget is parsed from its
/// input only under `feature('TOKEN_BUDGET')`, off in the production build.
fn turn_token_budget(input: &str) -> Option<i64> {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TokenBudget,
    )
    .then(|| parse_token_budget(input))
    .flatten()
}

/// Maps to CC `types/textInputTypes.ts:367-369` `isValidImagePaste`: an
/// image paste with content.
pub fn is_valid_image_paste(
    content: &crate::components::prompt_input::input_paste::PastedContent,
) -> bool {
    matches!(
        content,
        crate::components::prompt_input::input_paste::PastedContent::Image {
            data: Some(data),
            ..
        } if !data.is_empty()
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct HandlePromptSubmitResult {
    pub messages: Vec<RenderableMessage>,
    pub pending: Vec<PendingQueryMessage>,
    pub should_query: bool,
    /// Maps to CC `utils/handlePromptSubmit.ts` forwarding `result.allowedTools`
    /// into REPL's `onQuery` owner. Missing process output becomes `[]`.
    pub allowed_tools: Vec<String>,
    pub query_params: Option<QueryParams>,
    pub local_action: Option<SlashCommandAction>,
    /// `processUserInput`'s `model`, which `QueryEngine` reads
    /// (`QueryEngine.ts:410-415`) and the REPL's `onQuery` resolves against
    /// the session's (`handlePromptSubmit.ts:565-567`).
    pub model: Option<String>,
    /// `processUserInput`'s `effort`, handed to the REPL's `onQuery`
    /// (`handlePromptSubmit.ts:518`, `:570`).
    pub effort: Option<crate::utils::effort::EffortValue>,
    /// `processUserInput`'s `resultText`, which `QueryEngine` reads.
    pub result_text: Option<String>,
}

/// Rust holder for official `handlePromptSubmit(...)` dependencies.
/// The upstream implementation is a function that closes over React setters and
/// `QueryGuard`. Rust keeps the command list in this small value so iocraft
/// hooks can store it with `use_const` and clone it cheaply across renders.
#[derive(Clone, Debug)]
pub struct HandlePromptSubmit {
    /// Maps to CC `handlePromptSubmit` `BaseExecutionParams.commands`.
    commands: Arc<Vec<Command>>,
}

impl HandlePromptSubmit {
    pub fn new(commands: Arc<Vec<Command>>) -> Self {
        Self { commands }
    }

    /// Legacy/mock synchronous prompt path retained for unit tests only.
    /// Maps to the pre-actor compatibility seam; production REPL must use
    /// `submit_prompt_deferred_query(...)` and then `spawn_query(...)` so the
    /// SDK/main path never waits on `Vec<PendingQueryMessage>`.
    #[cfg(test)]
    pub async fn submit_prompt(
        &self,
        deps: &impl QueryDeps,
        input: String,
    ) -> HandlePromptSubmitResult {
        let turn_id = Uuid::new_v4().to_string();
        let token_budget = turn_token_budget(&input);
        let tool_use_context = crate::tool::ToolUseContext::default();
        let processed = process_user_input(ProcessUserInputParams {
            input: super::process_user_input::PromptValue::Text(input.clone()),
            image_metadata_texts: Vec::new(),
            uuid: Some(turn_id.clone()),
            mode: ProcessInputMode::Prompt,
            pre_expansion_input: None,
            skip_slash_commands: false,
            is_meta: false,
            commands: self.commands.clone(),
            tool_use_context: tool_use_context.clone(),
            image_content_blocks: Vec::new(),
            image_paste_ids: Vec::new(),
        })
        .await;
        let query_params = processed.should_query.then(|| QueryParams {
            turn_id,
            input,
            messages: processed.messages.clone(),
            model_messages: Vec::new(),
            query_source: processed.query_source.clone(),
            token_budget,
            task_budget: None,
            max_turns: None,
            fallback_model: None,
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context,
            system_prompt: Vec::new(),
            user_context: std::collections::BTreeMap::new(),
            system_context: std::collections::BTreeMap::new(),
        });
        let pending = query_params
            .as_ref()
            .map(|params| query(deps, params))
            .unwrap_or_default();

        HandlePromptSubmitResult {
            messages: processed.messages,
            pending,
            should_query: processed.should_query,
            allowed_tools: processed.allowed_tools.unwrap_or_default(),
            query_params,
            local_action: processed.local_action,
            model: processed.model,
            effort: processed.effort,
            result_text: processed.result_text,
        }
    }

    /// Converts an already-processed prompt/slash-command result into the
    /// caller-owned deferred query shape.
    ///
    /// Maps to CC `utils/handlePromptSubmit.ts` after
    /// `processUserInput(...)`/`processSlashCommand(...)` has returned. This is
    /// used by async prompt slash commands (notably MCP prompts) whose content
    /// must be fetched from the official service boundary before REPL can build
    /// `QueryParams`.
    pub fn submit_processed_prompt_deferred_query(
        &self,
        input: String,
        turn_id: String,
        processed: ProcessUserInputBaseResult,
        tool_permission_context: ToolPermissionContext,
    ) -> HandlePromptSubmitResult {
        let token_budget = turn_token_budget(&input);
        let query_params = processed.should_query.then(|| QueryParams {
            turn_id,
            input,
            messages: processed.messages.clone(),
            model_messages: Vec::new(),
            query_source: processed.query_source.clone(),
            token_budget,
            task_budget: None,
            max_turns: None,
            fallback_model: None,
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context: crate::tool::ToolUseContext::with_permission_context(
                tool_permission_context,
            ),
            system_prompt: Vec::new(),
            user_context: std::collections::BTreeMap::new(),
            system_context: std::collections::BTreeMap::new(),
        });

        HandlePromptSubmitResult {
            messages: processed.messages,
            pending: Vec::new(),
            should_query: processed.should_query,
            allowed_tools: processed.allowed_tools.unwrap_or_default(),
            query_params,
            local_action: processed.local_action,
            model: processed.model,
            effort: processed.effort,
            result_text: processed.result_text,
        }
    }

    /// Maps to: CC `handlePromptSubmit.ts:476-520` awaiting local-JSX
    /// completion through `processUserInput.ts:174-262`. Native callback
    /// continuation retains the original full context and never redispatches
    /// the slash command or duplicates the canonical hook tail.
    ///
    /// `permission_mode` is the one read when the command was dispatched: CC
    /// takes `const appState = context.getAppState()` at
    /// `processUserInput.ts:151`, ahead of the await on the command's dialog,
    /// and hands `appState.toolPermissionContext.mode` to the hooks at `:184`.
    /// A mode the user picked while the dialog was up is not what they get.
    pub(crate) async fn complete_local_command_deferred_query(
        &self,
        input: impl Into<super::process_user_input::PromptValue>,
        processed: ProcessUserInputBaseResult,
        context: crate::tool::ToolUseContext,
        permission_mode: crate::types::permissions::PermissionMode,
        hook_session_id: &str,
    ) -> HandlePromptSubmitResult {
        let input = input.into();
        let mode = crate::utils::permissions::permission_mode::permission_mode_internal_name(
            permission_mode,
        );
        // CC `processUserInput.ts:180`, `:202`.
        let hook_input = input.content_text().unwrap_or_default();
        let processed = super::process_user_input::continue_processed_user_input(
            processed,
            &hook_input,
            &input.to_js_string(),
            mode,
            hook_session_id,
        )
        .await;
        Self::into_deferred_query(hook_input, Uuid::new_v4().to_string(), processed, context)
    }

    /// Submit a prompt but defer query execution to the caller-owned actor.
    ///
    /// Maps to CC `REPL.tsx` threading `ToolPermissionContext` into query
    /// params. Production callers must pass the live REPL/app permission state;
    /// only the legacy `#[cfg(test)]` synchronous path constructs a default
    /// context for isolated unit tests.
    pub async fn submit_prompt_deferred_query(
        &self,
        input: String,
        tool_permission_context: ToolPermissionContext,
    ) -> HandlePromptSubmitResult {
        self.submit_prompt_deferred_query_with_context(
            super::process_user_input::PromptValue::Text(input),
            Vec::new(),
            crate::tool::ToolUseContext::with_permission_context(tool_permission_context),
            Vec::new(),
            Vec::new(),
            None,
            false,
        )
        .await
    }

    /// Full-context counterpart, through which print's QueryEngine submits
    /// (`QueryEngine.ts:416-428`); the REPL's input goes through the queued
    /// path ([`Self::submit_queued_commands_deferred_query_with_context`]).
    ///
    /// Maps to CC `handlePromptSubmit.ts::getToolUseContext(messages, [],
    /// abortController, mainLoopModel)`: local slash command callbacks must see
    /// the current typed history and live AppState, not a permission-only shell.
    ///
    /// `image_content_blocks` / `image_paste_ids` are CC's pasted-image inputs
    /// (`processTextPrompt.ts:66-88`); they become blocks of the single
    /// submitted user message rather than a message of their own.
    ///
    /// `uuid` is the caller's own id for the submitted message (CC
    /// `QueryEngine.ts:425` passes the SDK message's); an empty one is none,
    /// as `createUserMessage`'s `uuid || randomUUID()` reads it
    /// (`messages.ts:513`). `is_meta` is the QueryEngine's `options.isMeta`
    /// (`QueryEngine.ts:426`). `input` is the QueryEngine's prompt, a string
    /// or blocks; a block input comes normalized
    /// ([`super::process_user_input::normalize_input_blocks`]) with its
    /// `image_metadata_texts`.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_prompt_deferred_query_with_context(
        &self,
        input: super::process_user_input::PromptValue,
        image_metadata_texts: Vec<String>,
        tool_use_context: crate::tool::ToolUseContext,
        image_content_blocks: Vec<crate::types::message::UserContent>,
        image_paste_ids: Vec<u32>,
        uuid: Option<String>,
        is_meta: bool,
    ) -> HandlePromptSubmitResult {
        let turn_id = uuid
            .filter(|uuid| !uuid.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let input_text = input.content_text().unwrap_or_default();
        let params = ProcessUserInputParams {
            input,
            image_metadata_texts,
            uuid: Some(turn_id.clone()),
            mode: ProcessInputMode::Prompt,
            pre_expansion_input: None,
            skip_slash_commands: false,
            is_meta,
            commands: self.commands.clone(),
            tool_use_context: tool_use_context.clone(),
            image_content_blocks,
            image_paste_ids,
        };
        // Maps to CC `handlePromptSubmit.ts:476` `await processUserInput({...})`
        // — the outer layer, so a `UserPromptSubmit` hook can erase the
        // submission or stop the turn before any of it reaches `query`.
        let processed = process_user_input(params).await;
        Self::into_deferred_query(input_text, turn_id, processed, tool_use_context)
    }

    /// Same, minus the `UserPromptSubmit` hooks.
    ///
    /// For the inbox poller, which fires from a synchronous iocraft callback
    /// with no `.await`. Scheduled tasks and other queued prompts go through
    /// the queue and [`Self::submit_queued_commands_deferred_query_with_context`]
    /// instead. CC's `handleIncomingPrompt` (`REPL.tsx:5347-5374`) builds the
    /// user message and calls `onQuery` without `processUserInput` at all, so
    /// no hook sees it there either; running `process_user_input_base` here is
    /// the port's (TaskList #45, `docs/QUERY_GUARD_CENSUS.md`). The name is
    /// deliberately loud so it cannot be mistaken for the user path.
    pub fn submit_prompt_deferred_query_with_context_skipping_hooks(
        &self,
        input: String,
        tool_use_context: crate::tool::ToolUseContext,
        image_content_blocks: Vec<crate::types::message::UserContent>,
        image_paste_ids: Vec<u32>,
    ) -> HandlePromptSubmitResult {
        let turn_id = Uuid::new_v4().to_string();
        let processed =
            super::process_user_input::process_user_input_base(ProcessUserInputParams {
                input: super::process_user_input::PromptValue::Text(input.clone()),
                image_metadata_texts: Vec::new(),
                uuid: Some(turn_id.clone()),
                mode: ProcessInputMode::Prompt,
                pre_expansion_input: None,
                skip_slash_commands: false,
                is_meta: false,
                commands: self.commands.clone(),
                tool_use_context: tool_use_context.clone(),
                image_content_blocks,
                image_paste_ids,
            });
        Self::into_deferred_query(input, turn_id, processed, tool_use_context)
    }

    /// Maps to CC `queueProcessor.ts` passing a same-mode batch into
    /// `handlePromptSubmit({ queuedCommands })`. The queue processor isolates
    /// slash and bash commands; this owner still accepts the slash item so its
    /// `skipSlashCommands`, pasted metadata, UUID, and `isMeta` fields follow
    /// the same execution path as every other queued command. Each command
    /// goes through `processUserInput` (`handlePromptSubmit.ts:476`), its
    /// `UserPromptSubmit` hooks included, as a typed submit's does.
    pub async fn submit_queued_commands_deferred_query_with_context(
        &self,
        commands: Vec<crate::utils::message_queue_manager::QueuedCommand>,
        tool_use_context: crate::tool::ToolUseContext,
    ) -> HandlePromptSubmitResult {
        let inputs = commands
            .iter()
            .map(|command| command.value.clone())
            .collect::<Vec<_>>();
        let mut aggregate = HandlePromptSubmitResult {
            messages: Vec::new(),
            pending: Vec::new(),
            should_query: false,
            allowed_tools: Vec::new(),
            query_params: None,
            local_action: None,
            model: None,
            effort: None,
            result_text: None,
        };
        let mut is_first_command = true;
        for command in commands {
            let turn_id = command
                .uuid
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let image_content_blocks = if is_first_command {
                crate::components::prompt_input::input_paste::image_content_blocks(
                    &command.pasted_contents,
                )
            } else {
                Vec::new()
            };
            let image_paste_ids = if is_first_command {
                command
                    .pasted_contents
                    .values()
                    .filter_map(|content| match content {
                        crate::components::prompt_input::input_paste::PastedContent::Image {
                            id,
                            data: Some(data),
                            ..
                        } if !data.is_empty() => u32::try_from(*id).ok(),
                        _ => None,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let input = command.value.clone();
            let result = process_user_input(ProcessUserInputParams {
                input: super::process_user_input::PromptValue::Text(input.clone()),
                image_metadata_texts: Vec::new(),
                uuid: Some(turn_id.clone()),
                mode: ProcessInputMode::Prompt,
                pre_expansion_input: command.pre_expansion_value.clone(),
                skip_slash_commands: command.skip_slash_commands,
                is_meta: command.is_meta,
                commands: self.commands.clone(),
                tool_use_context: tool_use_context.clone(),
                image_content_blocks,
                image_paste_ids,
            })
            .await;
            let mut result = result;
            // CC `handlePromptSubmit.ts:497-512`: the command's user messages
            // carry its origin (a channel message's), or for a
            // task-notification `{kind: 'task-notification'}`, which stays
            // visible rather than meta.
            let origin = command.origin.clone().or_else(|| {
                (command.mode == "task-notification")
                    .then(|| serde_json::json!({ "kind": "task-notification" }))
            });
            if let Some(origin) = origin {
                for message in &mut result.messages {
                    if let crate::types::message::RenderableMessageKind::User { message, .. } =
                        &mut message.kind
                    {
                        message.origin = Some(origin.clone());
                    }
                }
            }
            aggregate.messages.extend(result.messages.clone());
            // CC `executeUserInput` (`handlePromptSubmit.ts:514-521`): the
            // turn takes `shouldQuery`, `allowedTools` and the rest from the
            // first command alone; the others only add their messages.
            if is_first_command {
                aggregate.should_query = result.should_query;
                aggregate.allowed_tools = result.allowed_tools.clone().unwrap_or_default();
                aggregate.local_action = result.local_action.clone();
                aggregate.model = result.model.clone();
                aggregate.effort = result.effort.clone();
                if result.should_query {
                    let mut current =
                        Self::into_deferred_query(input, turn_id, result, tool_use_context.clone());
                    if let Some(params) = current.query_params.as_mut() {
                        params.input = inputs.join("\n");
                    }
                    aggregate.pending.extend(current.pending);
                    aggregate.query_params = current.query_params;
                }
            }
            is_first_command = false;
        }
        aggregate
    }

    /// Shared tail of both: fold the dispatch result into the deferred query
    /// shape REPL owns.
    fn into_deferred_query(
        input: String,
        turn_id: String,
        processed: ProcessUserInputBaseResult,
        tool_use_context: crate::tool::ToolUseContext,
    ) -> HandlePromptSubmitResult {
        let token_budget = turn_token_budget(&input);
        let query_params = processed.should_query.then(|| QueryParams {
            turn_id,
            input,
            messages: processed.messages.clone(),
            model_messages: Vec::new(),
            query_source: processed.query_source.clone(),
            token_budget,
            task_budget: None,
            max_turns: None,
            fallback_model: None,
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context,
            system_prompt: Vec::new(),
            user_context: std::collections::BTreeMap::new(),
            system_context: std::collections::BTreeMap::new(),
        });

        HandlePromptSubmitResult {
            messages: processed.messages,
            pending: Vec::new(),
            should_query: processed.should_query,
            allowed_tools: processed.allowed_tools.unwrap_or_default(),
            query_params,
            local_action: processed.local_action,
            model: processed.model,
            effort: processed.effort,
            result_text: processed.result_text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{RenderableMessageKind, UserContent};
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{FeatureOverrideGuard, IsolatedProjectSettings, TEST_ENV_LOCK};

    #[test]
    fn active_prompt_and_bash_inputs_queue_after_immediate_ui_is_checked() {
        assert!(should_queue_submitted_input("prompt", true, false, false));
        assert!(should_queue_submitted_input("bash", false, true, false));
        assert!(!should_queue_submitted_input("prompt", true, false, true));
        assert!(!should_queue_submitted_input("local", true, false, false));
        assert!(!should_queue_submitted_input("prompt", false, false, false));
        assert_eq!(
            queued_command_for_submission(
                "  ! echo hi  ",
                "  ! echo hi  ",
                Default::default(),
                "bash"
            )
            .unwrap()
            .value,
            "echo hi"
        );
    }

    #[derive(Clone, Debug)]
    struct TestQueryDeps;

    impl QueryDeps for TestQueryDeps {
        fn call_model(
            &self,
            request: crate::query::deps::CallModelRequest,
        ) -> crate::query::deps::CallModelStreamFuture {
            let messages = request.messages;
            Box::pin(async move {
                let (tx, rx) = tokio::sync::mpsc::channel(1);
                let text = messages
                    .iter()
                    .rev()
                    .find_map(|message| match message {
                        crate::types::message::Message::User(user) => {
                            user.content.iter().find_map(|content| match content {
                                crate::types::message::UserContent::Text(text) => {
                                    Some(text.text.clone())
                                }
                                _ => None,
                            })
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                tx.send(
                    crate::services::api::claude::QueryModelStreamItem::Assistant(
                        crate::types::message::AssistantMessage {
                            uuid: uuid::Uuid::new_v4().to_string(),
                            timestamp: chrono::Utc::now(),
                            content: vec![crate::types::message::AssistantContent::Text(
                                format!("echo: {text}").into(),
                            )],
                            model: None,
                            stop_reason: Some(crate::types::message::StopReason::EndTurn),
                            usage: None,
                        },
                    ),
                )
                .await
                .ok();
                Ok(rx)
            })
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn local_command_continuation_matches_official_hooks_and_full_context() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let input_path =
            std::env::temp_dir().join(format!("permission-retry-hook-{}.json", Uuid::new_v4()));
        let session = "permissions-completion-hook";
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand {
                command: format!(
                    "cat > '{}'; printf '%s' '{{\"decision\":\"block\",\"reason\":\"retry denied by fixture\"}}'",
                    input_path.display()
                ),
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status: None,
                once: None,
                is_async: None,
                async_rewake: None,
            },
        );
        let processed =
            super::super::process_user_input::process_slash_command::local_command_ui_done_result(
                "allowed-tools",
                "",
                None,
                None,
                true,
                &["Permission granted for: echo test".into()],
            );
        let mut context = crate::tool::ToolUseContext::default();
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let mut opening_permission = (*store.get().tool_permission_context).clone();
        opening_permission.mode = crate::types::permissions::PermissionMode::Auto;
        store.replace_with(|state| state.set_tool_permission_context(opening_permission));
        context = context.with_app_store(store.clone());
        // What `processUserInput.ts:151` reads at dispatch.
        let dispatched_mode = context.get_app_state().tool_permission_context.mode;
        // Live state changes while the dialog is mounted; the hook must still
        // receive the source's captured appState permission mode.
        let mut live_permission = (*store.get().tool_permission_context).clone();
        live_permission.mode = crate::types::permissions::PermissionMode::Default;
        store.replace_with(|state| state.set_tool_permission_context(live_permission));
        context.debug = true;
        context.custom_system_prompt = Some("retained full context".into());
        context.agent_id = Some(session.into());
        let handler = HandlePromptSubmit::new(Arc::new(Vec::new()));
        let blocked = handler
            .complete_local_command_deferred_query(
                "/allowed-tools".to_string(),
                processed.clone(),
                context.clone(),
                dispatched_mode,
                session,
            )
            .await;
        let hook_input: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&input_path).unwrap()).unwrap();
        assert_eq!(hook_input["permission_mode"], "auto");
        assert_eq!(hook_input["prompt"], "/allowed-tools");
        std::fs::remove_file(&input_path).unwrap();
        assert!(!blocked.should_query);
        assert!(blocked.query_params.is_none());
        assert_eq!(blocked.messages.len(), 1);
        assert!(
            matches!(&blocked.messages[0].kind, RenderableMessageKind::System(crate::types::message::SystemMessage::Informational { content, .. }) if content.contains("retry denied by fixture") && content.ends_with("Original prompt: /allowed-tools"))
        );
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let resumed = handler
            .complete_local_command_deferred_query(
                "/allowed-tools".to_string(),
                processed,
                context,
                dispatched_mode,
                session,
            )
            .await;
        let params = resumed
            .query_params
            .expect("completed permission retry must request query");
        assert!(params.tool_use_context.debug);
        assert_eq!(
            params.tool_use_context.custom_system_prompt.as_deref(),
            Some("retained full context")
        );
        assert_eq!(params.tool_use_context.agent_id.as_deref(), Some(session));
        assert_eq!(params.input, "/allowed-tools");
        assert_eq!(params.messages.len(), 3);
    }

    /// CC `executeQueuedInput` → `handlePromptSubmit({ queuedCommands })` →
    /// `executeUserInput` → `processUserInput` (`handlePromptSubmit.ts:476`):
    /// a queued prompt meets the `UserPromptSubmit` hooks a typed one does.
    #[tokio::test(flavor = "current_thread")]
    async fn queued_commands_run_the_user_prompt_submit_hooks_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let session = "queued-prompt-hook";
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand {
                command: "printf '%s' '{\"decision\":\"block\",\"reason\":\"queued prompt denied by fixture\"}'"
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
        let mut context = crate::tool::ToolUseContext::default();
        context.agent_id = Some(session.into());
        let handler = HandlePromptSubmit::new(Arc::new(Vec::new()));
        let blocked = handler
            .submit_queued_commands_deferred_query_with_context(
                vec![crate::utils::message_queue_manager::QueuedCommand::new(
                    "queued hello".to_string(),
                    "prompt",
                )],
                context,
            )
            .await;
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        assert!(!blocked.should_query);
        assert!(blocked.query_params.is_none());
        assert!(blocked.messages.iter().any(|message| matches!(
            &message.kind,
            RenderableMessageKind::System(crate::types::message::SystemMessage::Informational { content, .. })
                if content.contains("queued prompt denied by fixture")
                    && content.ends_with("Original prompt: queued hello")
        )));
    }

    /// CC `handlePromptSubmit.ts:457-464`: the turn is tagged only when every
    /// command carries the same workload; a human prompt batched with a cron
    /// one leaves it untagged.
    #[test]
    fn a_turn_takes_its_commands_shared_workload_like_official() {
        use crate::utils::message_queue_manager::QueuedCommand;
        let cron = |value: &str| QueuedCommand {
            workload: Some("cron".to_string()),
            ..QueuedCommand::new(value, "prompt")
        };
        let typed = QueuedCommand::new("typed", "prompt");
        assert_eq!(turn_workload(&[]), None);
        assert_eq!(turn_workload(&[typed.clone()]), None);
        assert_eq!(
            turn_workload(&[cron("a"), cron("b")]).as_deref(),
            Some("cron")
        );
        assert_eq!(turn_workload(&[cron("a"), typed.clone()]), None);
        assert_eq!(turn_workload(&[typed, cron("a")]), None);
        let other = QueuedCommand {
            workload: Some("batch".to_string()),
            ..QueuedCommand::new("c", "prompt")
        };
        assert_eq!(turn_workload(&[cron("a"), other]), None);
    }

    /// CC `handlePromptSubmit.ts:476-512`: a task notification dequeued
    /// while idle — as `enqueueAgentNotification` queues it, without
    /// `isMeta` (`LocalAgentTask.tsx:345`) — becomes a visible user message
    /// stamped `origin: {kind: 'task-notification'}`, which the transcript
    /// renders as `UserAgentNotificationMessage`.
    #[tokio::test(flavor = "current_thread")]
    async fn an_idle_task_notification_is_a_visible_message_like_official() {
        use crate::utils::message_queue_manager as queue;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        crate::tasks::local_agent_task::enqueue_agent_notification_xml(
            "<task-notification>\n<task-id>a1</task-id>\n<status>completed</status>\n<summary>Agent done</summary>\n</task-notification>"
                .to_string(),
        );
        let notification = queue::dequeue(|_| true).expect("the queued notification");
        let handler = HandlePromptSubmit::new(Arc::new(Vec::new()));
        let submitted = handler
            .submit_queued_commands_deferred_query_with_context(
                vec![notification],
                crate::tool::ToolUseContext::default(),
            )
            .await;
        let user = submitted
            .messages
            .iter()
            .find_map(|message| match &message.kind {
                RenderableMessageKind::User { message, .. } => Some(message.clone()),
                _ => None,
            })
            .expect("the notification's user message");
        assert!(
            matches!(
                user.content.as_slice(),
                [crate::types::message::UserContent::Text(text)] if text.contains("<task-id>a1</task-id>")
            ),
            "{user:#?}"
        );
        assert_eq!(
            user.origin,
            Some(serde_json::json!({"kind": "task-notification"}))
        );
    }

    /// CC `handlePromptSubmit.ts:503-512`: a channel message dequeued while
    /// idle carries its `cmd.origin` onto its user message, and a command's
    /// own origin wins over the task-notification one (`cmd.origin ?? …`).
    #[tokio::test(flavor = "current_thread")]
    async fn an_idle_channel_message_carries_its_origin_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        crate::services::mcp::channel_notification::enqueue_channel_message_notification(
            "plugin:telegram:telegram",
            "hello",
            None,
        );
        let channel = queue::dequeue(|_| true).expect("the queued channel message");
        let origin = serde_json::json!({"kind": "channel", "server": "plugin:telegram:telegram"});
        let notification = queue::QueuedCommand {
            origin: Some(origin.clone()),
            ..queue::QueuedCommand::new("<task-notification/>", "task-notification")
        };
        let handler = HandlePromptSubmit::new(Arc::new(Vec::new()));
        for command in [channel, notification] {
            let submitted = handler
                .submit_queued_commands_deferred_query_with_context(
                    vec![command],
                    crate::tool::ToolUseContext::default(),
                )
                .await;
            let origins = submitted
                .messages
                .iter()
                .filter_map(|message| match &message.kind {
                    RenderableMessageKind::User { message, .. } => Some(message.origin.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(!origins.is_empty(), "{:#?}", submitted.messages);
            assert!(
                origins
                    .iter()
                    .all(|stamped| stamped.as_ref() == Some(&origin)),
                "{origins:?}"
            );
        }
    }

    /// CC `executeUserInput` (`handlePromptSubmit.ts:514-521`): a batch's
    /// `shouldQuery` is its first command's. A hook that stops the first
    /// prompt stops the turn even though it lets the second through.
    #[tokio::test(flavor = "current_thread")]
    async fn queued_batch_queries_on_its_first_command_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let session = "queued-batch-first-command";
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::utils::hooks::session_hooks::add_session_hook(
            session,
            crate::services::hooks::HookEvent::UserPromptSubmit,
            "",
            crate::services::hooks::HookCommand {
                command: "if grep -q 'blocked first'; then printf '%s' '{\"decision\":\"block\",\"reason\":\"first denied\"}'; fi"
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
        let mut context = crate::tool::ToolUseContext::default();
        context.agent_id = Some(session.into());
        let handler = HandlePromptSubmit::new(Arc::new(Vec::new()));
        let batch = |first: &str, second: &str| {
            vec![
                crate::utils::message_queue_manager::QueuedCommand::new(
                    first.to_string(),
                    "prompt",
                ),
                crate::utils::message_queue_manager::QueuedCommand::new(
                    second.to_string(),
                    "prompt",
                ),
            ]
        };
        let first_blocked = handler
            .submit_queued_commands_deferred_query_with_context(
                batch("blocked first", "allowed second"),
                context.clone(),
            )
            .await;
        let second_blocked = handler
            .submit_queued_commands_deferred_query_with_context(
                batch("allowed first", "blocked first again"),
                context,
            )
            .await;
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        assert!(!first_blocked.should_query);
        assert!(first_blocked.query_params.is_none());
        assert!(second_blocked.should_query);
        assert!(second_blocked.query_params.is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_prompt_matches_process_then_query_shape() {
        // Submitting a prompt runs the `UserPromptSubmit` hook path, which
        // captures the hooks-config snapshot lazily from `projectSettings`.
        // Unpinned, this reads THIS repository's `.claude/settings.json` and
        // leaves its hooks in the process-global snapshot for the rest of the
        // run — and would spawn them.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let result = handler
            .submit_prompt(&TestQueryDeps, "hello".to_string())
            .await;

        assert!(result.should_query);
        assert!(matches!(
            &result.messages[0].kind,
            RenderableMessageKind::User { message } if matches!(
                message.first_content_block(),
                Some(UserContent::Text(text)) if text == "hello"
            )
        ));
        assert!(result.pending.iter().any(|pending| matches!(
            &pending.message.kind,
            RenderableMessageKind::Assistant { message }
                if matches!(
                    message.first_content_block(),
                    Some(crate::types::message::AssistantContent::Text(text))
                        if text.contains("hello")
                )
        )));
    }

    /// CC `REPL.tsx:3903-3907` under `feature('TOKEN_BUDGET')`.
    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_deferred_query_carries_parsed_token_budget() {
        let _token_budget = FeatureOverrideGuard::set(FeatureFlag::TokenBudget, true);
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let mut permission_context = ToolPermissionContext::default();
        permission_context.mode = crate::types::permissions::PermissionMode::Plan;
        let result = handler
            .submit_prompt_deferred_query(
                "+500k keep working".to_string(),
                permission_context.clone(),
            )
            .await;

        assert_eq!(
            result
                .query_params
                .as_ref()
                .and_then(|params| params.token_budget),
            Some(500_000)
        );
        assert_eq!(
            result.query_params.as_ref().map(|params| (*params
                .tool_use_context
                .get_app_state()
                .tool_permission_context)
                .clone()),
            Some(permission_context)
        );
        assert!(result.pending.is_empty());
    }

    /// `TOKEN_BUDGET` is off in the production build (SrcRef
    /// `scripts/build.ts:56`): a "+500k" prompt sets no budget.
    #[tokio::test(flavor = "current_thread")]
    async fn the_production_build_parses_no_token_budget_from_a_prompt() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let result = handler
            .submit_prompt_deferred_query(
                "+500k keep working".to_string(),
                ToolPermissionContext::default(),
            )
            .await;

        let params = result.query_params.expect("a prompt queries");
        assert_eq!(params.token_budget, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn processed_prompt_allowed_tools_match_official_on_query_transport() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let processed = ProcessUserInputBaseResult {
            messages: vec![RenderableMessage::user_block(
                "cmd-1",
                UserContent::MetaText("MCP prompt body".to_string().into()),
            )],
            should_query: true,
            allowed_tools: Some(vec!["Read(/repo/**)".to_string()]),
            local_action: None,
            query_source: crate::constants::query_source::QuerySource::Prompt,
            model: None,
            effort: None,
            result_text: None,
        };

        let result = handler.submit_processed_prompt_deferred_query(
            "/review".to_string(),
            "turn-1".to_string(),
            processed,
            ToolPermissionContext::default(),
        );

        assert!(result.should_query);
        assert!(result.pending.is_empty());
        let params = result.query_params.as_ref().unwrap();
        assert_eq!(params.turn_id, "turn-1");
        assert_eq!(params.input, "/review");
        assert_eq!(params.messages.len(), 1);
        assert_eq!(result.allowed_tools, ["Read(/repo/**)"]);
        assert!(
            params
                .tool_use_context
                .get_app_state()
                .tool_permission_context
                .always_allow_rules
                .get(&crate::types::permissions::PermissionRuleSource::Command)
                .is_none()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_slash_command_does_not_query() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let result = handler
            .submit_prompt(&TestQueryDeps, "/config".to_string())
            .await;

        assert!(!result.should_query);
        assert!(result.pending.is_empty());
        assert_eq!(
            result.local_action,
            Some(SlashCommandAction::OpenLocalCommandUi {
                command: super::super::process_user_input::process_slash_command::LocalCommandUi::Settings {
                    default_tab: super::super::process_user_input::process_slash_command::LocalSettingsTab::Config,
                    has_assistant_messages: false,
                    is_connected_to_ide: false,
                },
                invocation: SlashCommandInvocation::new("config", ""),
            })
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_full_context_reaches_local_command_callbacks() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let context = crate::tool::ToolUseContext::default().with_messages(vec![
            crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "copy me".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            }),
        ]);
        let result = handler
            .submit_prompt_deferred_query_with_context(
                crate::utils::process_user_input::PromptValue::Text("/copy".to_string()),
                Vec::new(),
                context,
                Vec::new(),
                Vec::new(),
                None,
                false,
            )
            .await;

        assert!(!result.should_query);
        assert!(matches!(
            result.local_action,
            Some(SlashCommandAction::CopyToClipboard {
                content: crate::commands::copy::CopyContent { ref text, .. },
                ..
            }) if text == "copy me"
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_plan_description_copies_prepared_mode_into_query_context() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let context = crate::tool::ToolUseContext::default().with_app_store(store);
        let result = handler
            .submit_prompt_deferred_query_with_context(
                crate::utils::process_user_input::PromptValue::Text(
                    "/plan implement carefully".to_string(),
                ),
                Vec::new(),
                context,
                Vec::new(),
                Vec::new(),
                None,
                false,
            )
            .await;

        assert!(result.should_query);
        assert_eq!(
            result
                .query_params
                .as_ref()
                .expect("plan query")
                .tool_use_context
                .get_app_state()
                .tool_permission_context
                .mode,
            crate::types::permissions::PermissionMode::Plan
        );
    }

    /// CC `QueryEngine.ts:425` → `processTextPrompt` → `createUserMessage({
    /// uuid })`: the caller's id is the prompt message's own; an empty one is
    /// none (`uuid || randomUUID()`, `messages.ts:513`).
    #[tokio::test(flavor = "current_thread")]
    async fn the_callers_id_is_the_submitted_messages_like_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(Vec::new()));
        let submit = |uuid: Option<&str>| {
            handler.submit_prompt_deferred_query_with_context(
                crate::utils::process_user_input::PromptValue::Text("hello".to_string()),
                Vec::new(),
                crate::tool::ToolUseContext::default(),
                Vec::new(),
                Vec::new(),
                uuid.map(str::to_string),
                false,
            )
        };

        let given = submit(Some("sdk-1")).await;
        assert_eq!(given.messages[0].uuid, "sdk-1");
        assert_eq!(given.query_params.as_ref().unwrap().turn_id, "sdk-1");

        let empty = submit(Some("")).await;
        assert!(!empty.messages[0].uuid.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_prompt_submit_unknown_slash_command_does_not_query() {
        let handler = HandlePromptSubmit::new(std::sync::Arc::new(
            crate::commands::declared_commands_for_tests(),
        ));
        let result = handler
            .submit_prompt(&TestQueryDeps, "/unknown-command".to_string())
            .await;

        assert!(!result.should_query);
        assert!(result.pending.is_empty());
        assert!(result.local_action.is_none());
        // CC `processSlashCommand.tsx:443-470`: the caveat, then the answer
        // as a user row, which is also the result text.
        assert!(matches!(
            &result.messages[1].kind,
            RenderableMessageKind::User { .. }
        ));
        assert_eq!(
            result.result_text.as_deref(),
            Some("Unknown skill: unknown-command")
        );
    }
}
