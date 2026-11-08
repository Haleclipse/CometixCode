//! Model-backed `/compact` command owner.
//!
//! Maps to CC `commands/compact/compact.ts`. REPL owns only launch snapshots
//! and applying the returned typed result; compaction policy and cleanup live
//! here, as in the source command.

use crate::services::compact::auto_compact::AutoCompactCacheSafeParams;
use crate::services::compact::compact::CompactionResult;
use crate::types::message::Message;

#[derive(Clone, Debug)]
pub struct CompactCommandResult {
    pub compaction_result: CompactionResult,
    pub display_text: String,
}

/// Maps to CC `commands/compact/compact.ts:230-248` `buildDisplayText(...)`,
/// `chalk.dim` over the whole text included: the transcript shortcut unless
/// verbose, the hook text, then the upgrade tip (`getUpgradeMessage('tip')`,
/// which `call` reads).
pub fn build_display_text(
    verbose: bool,
    transcript_shortcut: &str,
    user_display_message: Option<&str>,
    upgrade_message: Option<&str>,
) -> String {
    let mut details = Vec::new();
    if !verbose {
        details.push(format!("({transcript_shortcut} to see full summary)"));
    }
    if let Some(message) = user_display_message.filter(|message| !message.is_empty()) {
        details.push(message.to_string());
    }
    if let Some(message) = upgrade_message.filter(|message| !message.is_empty()) {
        details.push(message.to_string());
    }
    chalk::Chalk::new()
        .dim()
        .apply(&format!("Compacted {}", details.join("\n")))
}

/// The message of what `call` throws when the compaction fails.
///
/// Maps to: CC `commands/compact/compact.ts:125-135` — the catch around the
/// compaction: canceled when the signal is aborted, the two known messages
/// as they are, anything else logged and wrapped as `Error during
/// compaction: ${error}` (an `Error` stringifies as `Error: <message>`).
/// "No messages to compact" is thrown before that try (`:48-50`).
fn compaction_error_message(context: &crate::tool::ToolUseContext, error: String) -> String {
    use crate::services::compact::compact::{
        ERROR_MESSAGE_INCOMPLETE_RESPONSE, ERROR_MESSAGE_NOT_ENOUGH_MESSAGES,
    };
    if context.abort_controller.is_aborted() {
        "Compaction canceled.".to_string()
    } else if error == ERROR_MESSAGE_NOT_ENOUGH_MESSAGES
        || error == ERROR_MESSAGE_INCOMPLETE_RESPONSE
    {
        error
    } else {
        crate::utils::log::log_error(crate::utils::log::LogError::new(&error));
        format!("Error during compaction: Error: {error}")
    }
}

/// Maps to CC `commands/compact/compact.ts:40-127` `call(...)`, excluding the
/// still-explicit SessionMemory/reactive alternatives. This is the traditional
/// model-backed branch: boundary projection → microcompact → compact → cleanup.
///
/// Not ported after the compaction: `setLastSummarizedMessageId(undefined)`
/// (`:112`, SessionMemory has no port) and `suppressCompactWarning()`
/// (`:115`, a second `createStore` instance, which waits on `AppStore`
/// becoming generic — `state/store.rs`).
pub async fn call(
    messages: Vec<Message>,
    context: &crate::tool::ToolUseContext,
    custom_instructions: &str,
) -> Result<CompactCommandResult, String> {
    let messages = crate::utils::messages::get_messages_after_compact_boundary(&messages);
    if messages.is_empty() {
        return Err("No messages to compact".to_string());
    }

    let compact_messages = crate::services::compact::micro_compact::microcompact_messages(
        messages,
        context,
        &crate::constants::query_source::QuerySource::Compact,
    )
    .messages;
    let cache_safe_params = get_cache_sharing_params(context, compact_messages.clone());
    // `args.trim()` goes down as it is (`:52`): an empty string is not
    // nullish, so PreCompact hooks see `""` (`services/compact/compact.ts:
    // 416` `customInstructions ?? null`).
    let compaction_result = crate::services::compact::compact::compact_conversation(
        compact_messages,
        context,
        &cache_safe_params,
        false,
        Some(custom_instructions),
        false,
    )
    .await
    .map_err(|error| compaction_error_message(context, error))?;

    crate::context::clear_user_context_cache();
    crate::services::compact::post_compact_cleanup::run_post_compact_cleanup(None);
    let shortcut = crate::keybindings::shortcut_format::get_shortcut_display(
        "app:toggleTranscript",
        &crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    let display_text = build_display_text(
        context.verbose,
        &shortcut,
        compaction_result.user_display_message.as_deref(),
        crate::utils::model::context_window_upgrade_check::get_upgrade_message("tip").as_deref(),
    );
    Ok(CompactCommandResult {
        compaction_result,
        display_text,
    })
}

/// Maps to CC `commands/compact/compact.ts:250-287` `getCacheSharingParams`:
/// the default system prompt for the context's tools, model, additional
/// working directories and MCP clients, made effective with the context's
/// custom and append prompts and no main-thread agent; the user and system
/// context as `getUserContext()`/`getSystemContext()` give them.
fn get_cache_sharing_params(
    context: &crate::tool::ToolUseContext,
    fork_context_messages: Vec<Message>,
) -> AutoCompactCacheSafeParams {
    let main_loop_model = context
        .main_loop_model
        .clone()
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model);
    // `context.getAppState().toolPermissionContext
    // .additionalWorkingDirectories`; without a live store the context's
    // snapshot is the same map.
    let additional_working_directories: Vec<String> = context
        .get_app_state()
        .map(|state| {
            state
                .tool_permission_context
                .additional_working_directories
                .keys()
                .cloned()
                .collect()
        })
        .unwrap_or_else(|| {
            context
                .tool_permission_context
                .additional_working_directories
                .keys()
                .cloned()
                .collect()
        });
    let default_system_prompt = crate::constants::prompts::get_system_prompt(
        &context.tools,
        &main_loop_model,
        &additional_working_directories,
        &context.mcp_state.clients,
    );
    let options = crate::utils::system_prompt::ToolUseContextOptions {
        main_loop_model: Some(main_loop_model),
    };
    let system_prompt = crate::utils::system_prompt::build_effective_system_prompt(
        crate::utils::system_prompt::BuildEffectiveSystemPromptArgs {
            main_thread_agent_definition: None,
            tool_use_context_options: Some(&options),
            custom_system_prompt: context.custom_system_prompt.as_deref(),
            default_system_prompt,
            append_system_prompt: context.append_system_prompt.as_deref(),
            override_system_prompt: None,
        },
    );
    AutoCompactCacheSafeParams {
        system_prompt,
        user_context: crate::context::get_user_context(),
        system_context: crate::context::get_system_context(),
        fork_context_messages,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `compact.ts:125-135`: aborted → canceled; the two known messages
    /// as they are; anything else wrapped, with the `Error` stringified.
    #[test]
    fn compaction_errors_carry_cc_messages() {
        use crate::services::compact::compact::{
            ERROR_MESSAGE_INCOMPLETE_RESPONSE, ERROR_MESSAGE_NOT_ENOUGH_MESSAGES,
        };
        let context = crate::tool::ToolUseContext::default();
        for known in [
            ERROR_MESSAGE_NOT_ENOUGH_MESSAGES,
            ERROR_MESSAGE_INCOMPLETE_RESPONSE,
        ] {
            assert_eq!(compaction_error_message(&context, known.to_string()), known);
        }
        assert_eq!(
            compaction_error_message(&context, "boom".to_string()),
            "Error during compaction: Error: boom"
        );

        let aborted = crate::tool::ToolUseContext::default();
        aborted.abort_controller.abort();
        assert_eq!(
            compaction_error_message(&aborted, ERROR_MESSAGE_NOT_ENOUGH_MESSAGES.to_string()),
            "Compaction canceled.",
            "the abort is checked first"
        );
    }

    /// CC `compact.ts:48-50` throws before the try for an empty history.
    #[tokio::test]
    async fn call_rejects_empty_history() {
        let result = call(Vec::new(), &crate::tool::ToolUseContext::default(), "").await;
        assert_eq!(result.unwrap_err(), "No messages to compact");
    }

    /// CC `getCacheSharingParams` (`compact.ts:264-270`) makes the prompt
    /// effective with no main-thread agent: the context's custom prompt
    /// replaces the default and its append prompt follows.
    #[test]
    fn cache_sharing_params_use_the_contexts_prompts_without_an_agent() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        // The coordinator prompt would take precedence (`systemPrompt.ts`).
        let _coordinator =
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_COORDINATOR_MODE");
        let context = crate::tool::ToolUseContext {
            custom_system_prompt: Some("CUSTOM".to_string()),
            append_system_prompt: Some("APPEND".to_string()),
            ..crate::tool::ToolUseContext::default()
        };
        let params = get_cache_sharing_params(&context, Vec::new());
        assert_eq!(
            params.system_prompt,
            vec!["CUSTOM".to_string(), "APPEND".to_string()]
        );
    }

    /// Expected values from CC's chalk 5.6.2 (`new Chalk({ level: 3 }).dim`),
    /// identical under Node and Bun: chalk closes and reopens the style
    /// around each newline.
    #[test]
    fn display_text_matches_official_detail_order() {
        let previous_level = chalk::stdout_level();
        chalk::set_stdout_level(3);
        assert_eq!(
            build_display_text(false, "ctrl+o", Some("Hook output"), Some("Upgrade tip")),
            "\u{1b}[2mCompacted (ctrl+o to see full summary)\u{1b}[22m\n\
             \u{1b}[2mHook output\u{1b}[22m\n\
             \u{1b}[2mUpgrade tip\u{1b}[22m"
        );
        assert_eq!(
            build_display_text(false, "ctrl+o", None, None),
            "\u{1b}[2mCompacted (ctrl+o to see full summary)\u{1b}[22m"
        );
        assert_eq!(
            build_display_text(true, "ctrl+o", None, None),
            "\u{1b}[2mCompacted \u{1b}[22m"
        );
        chalk::set_stdout_level(0);
        assert_eq!(build_display_text(true, "ctrl+o", None, None), "Compacted ");
        chalk::set_stdout_level(previous_level);
    }
}
