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

/// Maps to: CC `processSessionStartHooks(source, …)` (`utils/sessionStart.ts`),
/// async as CC's is. A caller with no async context of its own (the resume
/// paths) bridges it with `block_on_hook_future` at the call.
///
/// `Err` is the rejection a hook batch that throws leaves it with (CC's
/// `error.message`), for the caller to handle as CC's does.
///
/// `force_sync_execution` is CC's `forceSyncExecution` option (`:17`), which
/// only `--init-only` sets (`main.tsx:3646`).
pub async fn process_session_start_hooks(
    source: &str,
    session_id: Option<&str>,
    agent_type: Option<&str>,
    model: Option<&str>,
    force_sync_execution: bool,
) -> Result<Vec<HookResultMessage>, String> {
    if crate::utils::env_utils::is_bare_mode() {
        return Ok(Vec::new());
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
        force_sync_execution,
    )
    .await;
    // CC's loop (`:132-156`) has no catch, so a batch that throws rejects
    // this function: of what was yielded before, only the initial user
    // message the loop itself stored stands; the watch paths and the context
    // attachment after the loop (`:158-172`) never happen.
    if let Some(thrown) = results.thrown.clone() {
        for result in results.iter() {
            if let Some(initial_user_message) = result.initial_user_message.clone() {
                set_pending_initial_user_message(Some(initial_user_message));
            }
        }
        return Err(thrown);
    }
    Ok(hook_result_messages(&results))
}

/// Maps to: CC `utils/sessionStart.ts:177-232#processSetupHooks`.
///
/// `--bare` runs none. Plugin hooks are loaded first unless only managed
/// hooks are allowed. Then the Setup batch for `trigger` (`'init'` or
/// `'maintenance'`) runs without a signal, and its messages come back in
/// order, followed by one `hook_additional_context` attachment for all the
/// contexts. Unlike SessionStart it neither stores an initial user message
/// nor updates the watch paths.
///
/// `Err` is the rejection a batch that throws leaves it with: the loop
/// (`:203-218`) has no catch, so nothing after it happens.
pub async fn process_setup_hooks(
    trigger: &str,
    force_sync_execution: bool,
) -> Result<Vec<HookResultMessage>, String> {
    if crate::utils::env_utils::is_bare_mode() {
        return Ok(Vec::new());
    }
    let loaded =
        crate::utils::hooks::hooks_config_snapshot::load_hooks_config_from_settings_sources();
    if loaded.allow_managed_hooks_only {
        crate::utils::debug::log_for_debugging(
            "Skipping plugin hooks - allowManagedHooksOnly is enabled",
        );
    } else if let Err(error) = crate::utils::plugins::load_plugin_hooks::load_plugin_hooks() {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "Warning: Failed to load plugin hooks. Setup hooks from plugins will not execute. Error: {error}"
            ),
            crate::utils::debug::DebugLogLevel::Warn,
        );
    }
    let hooks_config = crate::services::hooks::load_hooks_config().config;
    let results = crate::services::hooks::lifecycle::execute_setup_hooks(
        &hooks_config,
        trigger,
        Vec::new(),
        None,
        force_sync_execution,
    )
    .await;
    if let Some(thrown) = results.thrown.clone() {
        return Err(thrown);
    }
    let mut messages = Vec::new();
    let mut additional_contexts = Vec::new();
    for result in results.iter() {
        if let Some(message) = &result.message {
            messages.push(message.clone());
        }
        if let Some(contexts) = &result.additional_contexts {
            additional_contexts.extend(contexts.iter().cloned());
        }
    }
    if !additional_contexts.is_empty() {
        messages.push(AttachmentMessage::new(Attachment::HookAdditionalContext {
            content: additional_contexts,
            hook_name: "Setup".to_string(),
            tool_use_id: "Setup".to_string(),
            hook_event: "Setup".to_string(),
        }));
    }
    Ok(messages)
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

        let hook_messages = crate::services::hooks::block_on_hook_future(
            process_session_start_hooks("startup", None, None, None, false),
        )
        .expect("no hook batch throws");
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();

        // The two hooks run at once and yield as they finish (`hooks.ts:2143`),
        // so only the collected additional context has a fixed place: last.
        let mut kinds = hook_messages
            .iter()
            .map(|message| message.attachment_type())
            .collect::<Vec<_>>();
        assert_eq!(kinds.last(), Some(&"hook_additional_context"));
        kinds.sort_unstable();
        assert_eq!(
            kinds,
            [
                "hook_additional_context",
                "hook_success",
                "hook_success",
                "hook_system_message",
            ]
        );
        assert!(hook_messages.iter().any(|message| matches!(
            &message.attachment,
            Attachment::HookSuccess { content, hook_name, .. }
                if content == "plain context" && hook_name == "SessionStart:startup"
        )));
        let batch_ids = hook_messages
            .iter()
            .filter_map(|message| match &message.attachment {
                Attachment::HookSuccess { tool_use_id, .. }
                | Attachment::HookSystemMessage { tool_use_id, .. } => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(batch_ids.len(), 1, "one toolUseID per batch");
        assert!(uuid::Uuid::parse_str(batch_ids.iter().next().unwrap()).is_ok());
        assert!(hook_messages.iter().any(|message| matches!(
            &message.attachment,
            Attachment::HookSystemMessage { content, hook_name, .. }
                if content == "note" && hook_name == "SessionStart:startup"
        )));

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

        let messages = crate::services::hooks::block_on_hook_future(process_session_start_hooks(
            "resume",
            Some("plugin-resume-session"),
            None,
            None,
            false,
        ))
        .expect("no hook batch throws");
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

    /// A SessionStart callback hook that waits for one word on `wait_for`,
    /// then says so on `answered` and answers `answer`.
    fn session_start_callback(
        answer: serde_json::Value,
        answered: Option<async_channel::Sender<()>>,
        wait_for: Option<async_channel::Receiver<()>>,
    ) -> crate::schemas::hooks::RegisteredHook {
        crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
            callback: std::sync::Arc::new(move |_input, _tool_use_id| {
                let answer = answer.clone();
                let answered = answered.clone();
                let wait_for = wait_for.clone();
                Box::pin(async move {
                    if let Some(wait_for) = wait_for {
                        let _ = wait_for.recv().await;
                    }
                    if let Some(answered) = answered {
                        let _ = answered.try_send(());
                    }
                    answer
                })
            }),
            timeout: Some(5),
            internal: false,
        })
    }

    /// Maps to: CC `sessionStart.ts:132-172` — the loop over
    /// `executeSessionStartHooks` has no catch, so a batch that throws (a
    /// callback naming another event, `hooks.ts:582-590`) rejects the whole
    /// function: the initial user message the loop stored before the throw
    /// stands, while the watch paths and the context attachment after the
    /// loop never happen. Without the throwing hook, the same first hook
    /// updates the watch paths. The throwing hook answers only once the first
    /// has.
    #[test]
    fn a_session_start_batch_that_throws_rejects_keeping_the_initial_message_like_official() {
        use crate::utils::hooks::file_changed_watcher::{
            file_changed_watcher_snapshot, initialize_file_changed_watcher_with_config,
            reset_file_changed_watcher_for_testing,
        };
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let previous_registered_hooks = crate::bootstrap::state::get_registered_hooks();
        let root = std::env::temp_dir().join(format!(
            "cometix-session-start-throw-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let watched = root.join("watched.env").display().to_string();
        let _ = take_initial_user_message();

        let run = |throwing: bool| {
            let (answered_tx, answered_rx) = async_channel::unbounded::<()>();
            let mut hooks = vec![session_start_callback(
                serde_json::json!({"hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": "context",
                    "initialUserMessage": "hello",
                    "watchPaths": [watched.clone()]
                }}),
                Some(answered_tx),
                None,
            )];
            if throwing {
                hooks.push(session_start_callback(
                    serde_json::json!({"hookSpecificOutput": {"hookEventName": "Setup"}}),
                    None,
                    Some(answered_rx),
                ));
            }
            crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
                "SessionStart".to_string(),
                vec![crate::schemas::hooks::RegisteredHookMatcher {
                    matcher: Some("startup".to_string()),
                    hooks,
                    plugin_root: None,
                    plugin_name: None,
                    plugin_id: None,
                }],
            )]));
            reset_file_changed_watcher_for_testing();
            initialize_file_changed_watcher_with_config(&root.display().to_string(), None);
            crate::services::hooks::block_on_hook_future(process_session_start_hooks(
                "startup", None, None, None, false,
            ))
        };

        let messages = run(false).expect("no hook batch throws");
        assert!(
            messages
                .iter()
                .any(|message| message.attachment_type() == "hook_additional_context")
        );
        assert_eq!(take_initial_user_message().as_deref(), Some("hello"));
        assert_eq!(
            file_changed_watcher_snapshot().dynamic_watch_paths,
            [watched.clone()]
        );

        let error = run(true).expect_err("the batch throws");
        assert_eq!(
            error,
            "Hook returned incorrect event name: expected 'SessionStart' but got 'Setup'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"Setup\"\n  }\n}"
        );
        assert_eq!(take_initial_user_message().as_deref(), Some("hello"));
        assert!(
            file_changed_watcher_snapshot()
                .dynamic_watch_paths
                .is_empty(),
            "the watch paths are not updated"
        );

        reset_file_changed_watcher_for_testing();
        match previous_registered_hooks {
            Some(config) => crate::bootstrap::state::replace_registered_hooks(config),
            None => crate::bootstrap::state::clear_registered_hooks(),
        }
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        let _ = std::fs::remove_dir_all(root);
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
