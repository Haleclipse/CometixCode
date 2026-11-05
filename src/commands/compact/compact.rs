//! Model-backed `/compact` command owner.
//!
//! Maps to CC `commands/compact/compact.ts`. REPL owns only launch snapshots
//! and applying the returned typed result; compaction policy and cleanup live
//! here, as in the source command.

use crate::services::compact::auto_compact::AutoCompactCacheSafeParams;
use crate::services::compact::compact::CompactionResult;
use crate::types::message::Message;

#[derive(Clone, Debug)]
pub struct CompactCommandCacheContext {
    pub system_prompt: crate::services::api::claude::SystemPrompt,
    pub user_context: std::collections::BTreeMap<String, String>,
    pub system_context: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct CompactCommandResult {
    pub compaction_result: CompactionResult,
    pub display_text: String,
}

/// Maps to CC `commands/compact/compact.ts:230-248` `buildDisplayText(...)`,
/// `chalk.dim` over the whole text included. Upgrade-tip delivery remains with
/// the future model-upgrade service; the command preserves source ordering for
/// the transcript shortcut and hook text.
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
pub async fn call<F>(
    messages: Vec<Message>,
    context: &crate::tool::ToolUseContext,
    cache_context: F,
    custom_instructions: &str,
) -> Result<CompactCommandResult, String>
where
    F: FnOnce() -> CompactCommandCacheContext + Send,
{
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
    let cache_context = cache_context();
    let cache_safe_params = AutoCompactCacheSafeParams {
        system_prompt: cache_context.system_prompt,
        user_context: cache_context.user_context,
        system_context: cache_context.system_context,
        fork_context_messages: compact_messages.clone(),
    };
    let instructions = (!custom_instructions.is_empty()).then_some(custom_instructions);
    let compaction_result = crate::services::compact::compact::compact_conversation(
        compact_messages,
        context,
        &cache_safe_params,
        false,
        instructions,
        false,
    )
    .await
    .map_err(|error| compaction_error_message(context, error))?;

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
        None,
    );
    Ok(CompactCommandResult {
        compaction_result,
        display_text,
    })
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

    #[tokio::test]
    async fn call_rejects_empty_history_before_building_cache_context() {
        let cache_built = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cache_built_for_call = cache_built.clone();
        let result = call(
            Vec::new(),
            &crate::tool::ToolUseContext::default(),
            move || {
                cache_built_for_call.store(true, std::sync::atomic::Ordering::SeqCst);
                CompactCommandCacheContext {
                    system_prompt: Vec::new(),
                    user_context: std::collections::BTreeMap::new(),
                    system_context: std::collections::BTreeMap::new(),
                }
            },
            "",
        )
        .await;
        assert_eq!(result.unwrap_err(), "No messages to compact");
        assert!(!cache_built.load(std::sync::atomic::Ordering::SeqCst));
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
