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
    // .additionalWorkingDirectories`.
    let additional_working_directories: Vec<String> = context
        .get_app_state()
        .tool_permission_context
        .additional_working_directories
        .keys()
        .cloned()
        .collect();
    let default_system_prompt = crate::constants::prompts::get_system_prompt(
        &context.tools,
        &main_loop_model,
        &additional_working_directories,
        &context.mcp_clients,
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

    /// Maps to: CC `commands/compact/compact.ts:125-135` — a compaction that
    /// fails with anything but the two known messages throws `Error during
    /// compaction: ${error}`, which is what the local command shows when a
    /// SessionStart batch throws (`services/compact/compact.ts:592`); once the
    /// signal is aborted it is a cancellation whatever the error.
    #[test]
    fn a_failed_compaction_is_wrapped_unless_known_or_canceled_like_official() {
        use crate::services::compact::compact::{
            ERROR_MESSAGE_INCOMPLETE_RESPONSE, ERROR_MESSAGE_NOT_ENOUGH_MESSAGES,
        };
        let thrown = "Hook returned incorrect event name: expected 'SessionStart' but got 'Setup'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"Setup\"\n  }\n}";
        let context = crate::tool::ToolUseContext::default();
        assert_eq!(
            compaction_error_message(&context, thrown.to_string()),
            format!("Error during compaction: Error: {thrown}")
        );
        for known in [
            ERROR_MESSAGE_NOT_ENOUGH_MESSAGES,
            ERROR_MESSAGE_INCOMPLETE_RESPONSE,
        ] {
            assert_eq!(compaction_error_message(&context, known.to_string()), known);
        }
        context.abort_controller.abort();
        assert_eq!(
            compaction_error_message(&context, thrown.to_string()),
            "Compaction canceled."
        );
    }
}
