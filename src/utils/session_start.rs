//! Session-start / setup hook orchestration.
//!
//! Maps to: CC `utils/sessionStart.ts`.

use std::sync::Mutex;

use crate::services::hooks::AggregatedHookResult;
use crate::types::message::{Attachment, AttachmentMessage, HookResultMessage};

static PENDING_INITIAL_USER_MESSAGE: Mutex<Option<String>> = Mutex::new(None);

/// Maps to: CC `takeInitialUserMessage()`.
pub fn take_initial_user_message() -> Option<String> {
    PENDING_INITIAL_USER_MESSAGE
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

fn set_pending_initial_user_message(message: Option<String>) {
    if let Ok(mut slot) = PENDING_INITIAL_USER_MESSAGE.lock() {
        *slot = message;
    }
}

/// Maps to: CC `processSessionStartHooks`' loop over `executeSessionStartHooks`
/// (`sessionStart.ts:132-172`): each yielded message in order — the per-hook
/// `hook_success`/`hook_non_blocking_error`/`hook_cancelled`/
/// `hook_blocking_error` and the `hook_system_message`s — then one
/// `hook_additional_context` for all the contexts. A blocking error is
/// ignored, as there.
fn hook_result_messages(results: &[AggregatedHookResult]) -> Vec<HookResultMessage> {
    let mut messages = Vec::new();
    let mut additional_contexts = Vec::new();
    let mut watch_paths = Vec::new();

    for result in results {
        if let Some(message) = &result.message {
            messages.push(message.clone());
        }
        if let Some(contexts) = &result.additional_contexts {
            additional_contexts.extend(contexts.iter().cloned());
        }
        if let Some(initial_user_message) = result.initial_user_message.clone() {
            set_pending_initial_user_message(Some(initial_user_message));
        }
        if let Some(paths) = &result.watch_paths {
            watch_paths.extend(paths.iter().cloned());
        }
    }

    if !watch_paths.is_empty() {
        crate::utils::hooks::file_changed_watcher::update_watch_paths(watch_paths);
    }
    // CC `:162-172`: one attachment for all of them, after the per-hook
    // messages.
    if !additional_contexts.is_empty() {
        messages.push(AttachmentMessage::new(Attachment::HookAdditionalContext {
            content: additional_contexts,
            hook_name: "SessionStart".to_string(),
            tool_use_id: "SessionStart".to_string(),
            hook_event: "SessionStart".to_string(),
        }));
    }
    messages
}

/// Async owner for CC `processSessionStartHooks(source, …)` used from query
/// and compact tasks. This avoids nesting `block_on` inside Tokio workers.
pub async fn process_session_start_hooks_async(
    source: &str,
    session_id: Option<&str>,
    agent_type: Option<&str>,
    model: Option<&str>,
) -> Vec<HookResultMessage> {
    if crate::utils::env_utils::is_bare_mode() {
        return Vec::new();
    }
    let loaded =
        crate::utils::hooks::hooks_config_snapshot::load_hooks_config_from_settings_sources();
    if !loaded.allow_managed_hooks_only && !loaded.disable_all_hooks {
        if let Err(error) = crate::utils::plugins::load_plugin_hooks::load_plugin_hooks() {
            crate::utils::debug::log_for_debugging(&format!(
                "Warning: Failed to load plugin hooks during {source}: {error}"
            ));
        }
    }
    // Re-read after `load_plugin_hooks`: the settings snapshot is immutable,
    // while registered plugin matchers were atomically installed above.
    let hooks_config = crate::services::hooks::load_hooks_config().config;
    // CC `:131`: the given agent type, else the main thread's.
    let resolved_agent_type = agent_type
        .map(str::to_string)
        .or_else(crate::bootstrap::state::get_main_thread_agent_type);
    let results = crate::services::hooks::lifecycle::execute_session_start_hooks(
        &hooks_config,
        source,
        session_id,
        resolved_agent_type.as_deref(),
        model,
        Vec::new(),
        // CC `processSessionStartHooks` passes `undefined` for the signal
        // (`utils/sessionStart.ts:132-140`).
        None,
    )
    .await;
    hook_result_messages(&results)
}

/// Synchronous startup adapter for call sites that run before the Tokio query
/// runtime. Async consumers must call [`process_session_start_hooks_async`].
pub fn process_session_start_hooks(
    source: &str,
    session_id: Option<&str>,
    agent_type: Option<&str>,
    model: Option<&str>,
) -> Vec<HookResultMessage> {
    crate::services::hooks::block_on_hook_future(process_session_start_hooks_async(
        source, session_id, agent_type, model,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{Message, RenderableMessageKind, UserContent};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn system_message(content: &str) -> AggregatedHookResult {
        AggregatedHookResult {
            message: Some(AttachmentMessage::new(Attachment::HookSystemMessage {
                content: content.to_string(),
                hook_name: "SessionStart:startup".to_string(),
                tool_use_id: "batch".to_string(),
                hook_event: "SessionStart".to_string(),
            })),
            ..Default::default()
        }
    }

    fn context(content: &str) -> AggregatedHookResult {
        AggregatedHookResult {
            additional_contexts: Some(vec![content.to_string()]),
            ..Default::default()
        }
    }

    /// CC `sessionStart.ts:132-172`: the yielded messages in order, then the
    /// contexts as one attachment; the initial user message is set aside.
    #[test]
    fn process_session_start_hook_results_collects_messages_and_context() {
        set_pending_initial_user_message(None);
        let results = vec![
            system_message("hello from hook"),
            context("ctx-a"),
            AggregatedHookResult {
                initial_user_message: Some("auto prompt".to_string()),
                ..Default::default()
            },
            context("ctx-b"),
        ];
        let hook_messages = hook_result_messages(&results);
        assert_eq!(hook_messages.len(), 2);
        assert!(matches!(
            &hook_messages[0].attachment,
            Attachment::HookSystemMessage { content, .. } if content == "hello from hook"
        ));
        assert!(matches!(
            &hook_messages[1].attachment,
            Attachment::HookAdditionalContext { content, .. } if content == &["ctx-a", "ctx-b"]
        ));
        assert_eq!(take_initial_user_message().as_deref(), Some("auto prompt"));
        assert!(take_initial_user_message().is_none());
    }

    /// The original gap: a hook that prints plain text gets CC's
    /// `hook_success` (`hooks.ts:2616-2646`), which reaches the model as
    /// `<hookName> hook success: <stdout>` (`messages.ts:4099-4116`) and does
    /// not render; a JSON hook's `systemMessage` and `additionalContext` are
    /// yielded by the outer loop under the same hookName and batch id.
    #[cfg(not(windows))]
    #[test]
    fn session_start_plain_output_reaches_the_model_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "SessionStart": [{"matcher": "startup", "hooks": [
                        {"type": "command", "command": "printf '  plain context \\n'", "timeout": 5},
                        {
                            "type": "command",
                            "command": r#"printf '%s' '{"systemMessage":"note","hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"json context"}}'"#,
                            "timeout": 5
                        }
                    ]}]
                })),
                ..Default::default()
            },
            None,
            false,
        );

        let hook_messages = process_session_start_hooks("startup", None, None, None);
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();

        let kinds = hook_messages
            .iter()
            .map(|message| message.attachment_type())
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                "hook_success",
                "hook_success",
                "hook_system_message",
                "hook_additional_context"
            ]
        );
        assert!(matches!(
            &hook_messages[0].attachment,
            Attachment::HookSuccess { content, hook_name, .. }
                if content == "plain context" && hook_name == "SessionStart:startup"
        ));
        let batch_ids = hook_messages[..3]
            .iter()
            .map(|message| match &message.attachment {
                Attachment::HookSuccess { tool_use_id, .. }
                | Attachment::HookSystemMessage { tool_use_id, .. } => tool_use_id.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(batch_ids.len(), 1, "one toolUseID per batch");
        assert!(uuid::Uuid::parse_str(batch_ids.iter().next().unwrap()).is_ok());
        assert!(matches!(
            &hook_messages[2].attachment,
            Attachment::HookSystemMessage { content, hook_name, .. }
                if content == "note" && hook_name == "SessionStart:startup"
        ));

        let messages = hook_messages
            .into_iter()
            .map(Message::Attachment)
            .collect::<Vec<_>>();
        let rendered = crate::utils::messages::normalize_messages(&messages)
            .into_iter()
            .filter(|row| {
                !crate::components::messages::null_rendering_attachments::is_null_rendering_attachment(row)
            })
            .count();
        assert_eq!(rendered, 1, "only the system message renders");
        let for_api = format!(
            "{:?}",
            crate::utils::messages::normalize_messages_for_api(messages)
        );
        assert!(
            for_api.contains("SessionStart:startup hook success: plain context"),
            "{for_api}"
        );
        assert!(
            for_api.contains("SessionStart hook additional context: json context"),
            "{for_api}"
        );
        assert!(!for_api.contains("note"), "{for_api}");
    }

    #[test]
    fn session_start_loads_inline_plugin_hooks_before_resume_execution() {
        // Mirror the process runtime published by the production entrypoint.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-plugin-session-start-{}",
            uuid::Uuid::new_v4()
        ));
        let plugin = root.join("formatter");
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::write(
            plugin.join(".claude-plugin/plugin.json"),
            serde_json::json!({"name": "formatter"}).to_string(),
        )
        .unwrap();
        std::fs::write(
            plugin.join("hooks/hooks.json"),
            serde_json::json!({
                "description": "test hooks",
                "hooks": {
                    "SessionStart": [{
                        "matcher": "resume",
                        "hooks": [{
                            "type": "command",
                            "command": "echo plugin-session-start",
                            "timeout": 5
                        }]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();

        let _env = [
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
        ];
        let previous_inline = crate::bootstrap::state::get_inline_plugins();
        let previous_registered_hooks = crate::bootstrap::state::get_registered_hooks();
        // Relocating CLAUDE_CONFIG_DIR also relocates `~/.claude.json`
        // (`utils/config.rs:119-120`), so the scratch root above carries no
        // `hasTrustDialogAccepted` for any path — an UNTRUSTED workspace. CC
        // skips every hook in that state (`utils/hooks.ts:1994-1999` over
        // `computeTrustDialogAccepted`'s false default, `utils/config.ts:705`),
        // which this port now honours in `should_skip_hook_execution`. This test
        // is about plugin hooks being LOADED before resume, not about trust, so
        // it states trust instead of inheriting it from the scratch root.
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        crate::bootstrap::state::set_inline_plugins(vec![plugin]);
        crate::utils::plugins::load_plugin_hooks::clear_plugin_hook_cache();
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson::default(),
            None,
            false,
        );

        let messages =
            process_session_start_hooks("resume", Some("plugin-resume-session"), None, None);
        assert!(messages.iter().any(|message| matches!(
            &message.attachment,
            Attachment::HookSuccess { content, .. } if content == "plugin-session-start"
        )));

        crate::bootstrap::state::set_inline_plugins(previous_inline);
        crate::utils::plugins::load_plugin_hooks::clear_plugin_hook_cache();
        match previous_registered_hooks {
            Some(config) => crate::bootstrap::state::replace_registered_hooks(config),
            None => crate::bootstrap::state::clear_registered_hooks(),
        }
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `sessionStart.ts:131`: `agentType ?? getMainThreadAgentType()`, so
    /// `/clear` and compact, which pass no agent type, report the `--agent`
    /// session's; a given type still wins.
    #[cfg(not(windows))]
    #[test]
    fn session_start_hooks_fall_back_to_the_main_thread_agent_type() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let marker = std::env::temp_dir().join(format!(
            "cometix-session-start-agent-type-{}.jsonl",
            uuid::Uuid::new_v4()
        ));
        let path = marker.display().to_string().replace('\'', "'\\''");
        let command = format!("cat >> '{path}'; printf '\\n' >> '{path}'");
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "SessionStart": [{"hooks": [{"type": "command", "command": command, "timeout": 5}]}]
                })),
                ..Default::default()
            },
            None,
            false,
        );
        crate::bootstrap::state::set_main_thread_agent_type(Some("reviewer".to_string()));

        process_session_start_hooks("clear", None, None, None);
        process_session_start_hooks("compact", None, Some("explorer"), None);

        let text = std::fs::read_to_string(&marker).unwrap();
        let _ = std::fs::remove_file(&marker);
        let agent_types = serde_json::Deserializer::from_str(&text)
            .into_iter::<serde_json::Value>()
            .map(|input| input.unwrap()["agent_type"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            agent_types,
            [serde_json::json!("reviewer"), serde_json::json!("explorer")]
        );
    }

    /// The messages are plain attachment messages, so the conversation's
    /// two readings of them are CC's: the render list keeps the system
    /// message and drops the context (`nullRenderingAttachments.ts:16`), and
    /// the API sees the context alone (`messages.ts:4117-4128`), never the
    /// system message.
    #[test]
    fn session_start_messages_render_and_reach_the_model_as_attachments() {
        let hook_messages =
            hook_result_messages(&[system_message("resume system"), context("resume context")]);
        let messages = hook_messages
            .into_iter()
            .map(Message::Attachment)
            .collect::<Vec<_>>();

        let rendered = crate::utils::messages::normalize_messages(&messages)
            .into_iter()
            .filter(|row| {
                !crate::components::messages::null_rendering_attachments::is_null_rendering_attachment(row)
            })
            .collect::<Vec<_>>();
        assert_eq!(rendered.len(), 1);
        assert!(matches!(
            &rendered[0].kind,
            RenderableMessageKind::Attachment(Attachment::HookSystemMessage { content, .. })
                if content == "resume system"
        ));

        let for_api = crate::utils::messages::normalize_messages_for_api(messages);
        assert_eq!(for_api.len(), 1);
        assert!(
            matches!(
                &for_api[0],
                Message::User(user) if matches!(
                    user.content.as_slice(),
                    [UserContent::MetaText(text)]
                        if text.contains("SessionStart hook additional context: resume context")
                )
            ),
            "{for_api:?}"
        );
    }
}
