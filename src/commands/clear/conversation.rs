//! Conversation clearing utility.
//!
//! Maps to: CC `commands/clear/conversation.ts`.
//! Heavier than [`super::caches`]; keep lazy-called from `/clear` only.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::state::app_state_store::AppState;
use crate::state::store::AppStore;
use crate::tasks::types::TaskState;
use crate::types::message::HookResultMessage;

/// Maps to: CC `clearConversation`'s parameters (`conversation.ts:49-65`).
/// `getAppState`/`setAppState` are the store. `discoveredSkillNames` has no
/// counterpart: the port's set lives on each turn's tool context, not on
/// the REPL.
pub struct ClearConversationParams<'a> {
    /// `setMessages(() => messages)`: the conversation, replaced.
    pub set_messages: &'a mut (dyn FnMut(Vec<HookResultMessage>) + Send),
    pub read_file_state: &'a crate::tool::SharedFileStateCache,
    pub loaded_nested_memory_paths: Option<&'a crate::tool::SharedOrderedTriggerSet>,
    pub store: &'a AppStore,
    /// `setConversationId(randomUUID())`: a new conversation id.
    pub set_conversation_id: Option<&'a mut (dyn FnMut() + Send)>,
}

/// Maps to: CC `shouldKillTask` —
/// `'isBackgrounded' in task && task.isBackgrounded === false`.
pub fn should_kill_task(task: &TaskState) -> bool {
    match task {
        TaskState::LocalShell(task) => !task.is_backgrounded,
        TaskState::LocalAgent(task) => !task.is_backgrounded,
        TaskState::Other(other) => other.is_backgrounded == Some(false),
        // Neither carries `isBackgrounded`, so CC's `'isBackgrounded' in task`
        // narrowing is false.
        TaskState::InProcessTeammate(_) | TaskState::Dream(_) => false,
    }
}

/// Collect agent IDs that should survive cache wipe (CC preservedAgentIds).
pub fn collect_preserved_agent_ids(tasks: &BTreeMap<String, Arc<TaskState>>) -> HashSet<String> {
    let mut preserved = HashSet::new();
    for task in tasks.values() {
        if should_kill_task(task) {
            continue;
        }
        match task.as_ref() {
            // CC `:103-104` — `preservedAgentIds.add(task.identity.agentId)`.
            TaskState::InProcessTeammate(teammate) => {
                preserved.insert(teammate.identity.agent_id.clone());
            }
            // CC `:100-102` — `preservedAgentIds.add(task.agentId)`.
            TaskState::LocalAgent(agent) => {
                if !agent.agent_id.is_empty() {
                    preserved.insert(agent.agent_id.clone());
                }
            }
            TaskState::LocalShell(_) | TaskState::Dream(_) | TaskState::Other(_) => {}
        }
    }
    preserved
}

/// Running preserved `local_agent` tasks whose TaskOutput symlink should be
/// re-pointed after session id regeneration, as `(task id, agent id)`.
/// Maps to CC `conversation.ts:218-224`.
fn collect_running_local_agent_repoints(
    tasks: &BTreeMap<String, Arc<TaskState>>,
) -> Vec<(String, String)> {
    tasks
        .values()
        .filter(|task| !should_kill_task(task))
        .filter_map(|task| crate::tasks::local_agent_task::is_local_agent_task(task))
        .filter(|agent| agent.status == "running" && !agent.task_id.is_empty())
        .map(|agent| (agent.task_id.clone(), agent.agent_id.clone()))
        .collect()
}

/// Partition the tasks map on `/clear`: remove foreground-task entries and
/// return them for the caller to kill; preserve everything else (CC
/// setAppState tasks partition, conversation.ts:136-192). Pure state
/// transform — no kill/abort side effects here.
fn partition_tasks_on_clear(
    tasks: &mut BTreeMap<String, Arc<TaskState>>,
) -> Vec<(String, Arc<TaskState>)> {
    let kill_ids: Vec<String> = tasks
        .iter()
        .filter(|(_, task)| should_kill_task(task))
        .map(|(id, _)| id.clone())
        .collect();
    kill_ids
        .into_iter()
        .filter_map(|task_id| tasks.remove(&task_id).map(|task| (task_id, task)))
        .collect()
}

/// Kill the foreground tasks the partition dropped. Maps to: CC
/// `commands/clear/conversation.ts:146-165` — the abort/cleanup block. CC
/// runs it inside the updater; its aborts are plain side effects that never
/// write state, so running them after the store install is equivalent.
fn kill_partitioned_tasks(killed: Vec<(String, Arc<TaskState>)>) {
    for (task_id, task) in killed {
        match task.as_ref() {
            TaskState::LocalShell(shell) => {
                // CC :147-160 — a running task: kill + cleanup the shell
                // command, then `unregisterCleanup`.
                if shell.status == "running" {
                    if let Some(command) = &shell.shell_command {
                        command.kill();
                        command.cleanup();
                    }
                    if let Some(cleanup) = &shell.unregister_cleanup {
                        cleanup.unregister();
                    }
                }
            }
            TaskState::LocalAgent(agent) => {
                // CC :147-160 — a running task: the updater aborts the
                // controller directly (`'abortController' in task`), then
                // `unregisterCleanup`; it does NOT run killAsyncAgent. The
                // AppState entry is already gone, so the abort catch's
                // killAsyncAgent and its notification CAS
                // (LocalAgentTask.tsx:299-312) are no-ops on the deleted id
                // (framework.ts:55-56) — no ghost `<task-notification>` in
                // the post-clear session.
                if agent.status == "running" {
                    agent.abort_controller.abort();
                    if let Some(cleanup) = &agent.unregister_cleanup {
                        cleanup.unregister();
                    }
                }
            }
            TaskState::InProcessTeammate(_) | TaskState::Dream(_) | TaskState::Other(_) => {}
        }
        // CC :165 — `void evictTaskOutput(taskId)`.
        let _ = futures::executor::block_on(crate::utils::task::disk_output::evict_task_output(
            &task_id,
        ));
    }
}

/// Apply the AppState slice of CC `clearConversation` `setAppState`.
pub fn apply_clear_conversation_app_state(store: &AppStore) {
    // CC conversation.ts:136-192 — the updater only partitions/builds next
    // state; the kills run after the install (see kill_partitioned_tasks).
    let killed = store.replace_with(apply_clear_conversation_app_state_mut);
    kill_partitioned_tasks(killed);
}

/// CC `conversation.ts:168-190` resets five fields — `tasks`,
/// `standaloneAgentContext`, `fileHistory`, `attribution`, `mcp` — and spreads
/// the rest of `prev`: the foregrounded task id, the inbox, the worker
/// sandbox permissions and the pending worker/sandbox requests keep their
/// values.
fn apply_clear_conversation_app_state_mut(state: &mut AppState) -> Vec<(String, Arc<TaskState>)> {
    // P4 identity: fresh map Arc on the /clear partition (CC's tasks spread).
    let killed = partition_tasks_on_clear(Arc::make_mut(&mut state.tasks));
    state.standalone_agent_context = None;
    // P4 identity: fresh Arcs mirror CC's fresh-object resets (`{...empty}`).
    state.file_history = Arc::new(crate::utils::file_history::FileHistoryState::default());
    state.attribution =
        Arc::new(crate::utils::commit_attribution::create_empty_attribution_state());
    state.mcp = Arc::new(crate::state::app_state_store::McpState {
        plugin_reconnect_key: state.mcp.plugin_reconnect_key,
        ..Default::default()
    });
    killed
}

/// Maps to: CC `clearConversation(...)` (`conversation.ts:49-251`). Its two
/// waits are the SessionEnd hooks — the whole run bounded by
/// `getSessionEndHookTimeoutMs()` — and the SessionStart hooks; the caller's
/// task, the REPL's, keeps rendering and taking keys meanwhile, as CC's event
/// loop does. Everything between them runs in one go, so no frame shows a
/// half-cleared conversation.
pub async fn clear_conversation(params: ClearConversationParams<'_>) {
    let ClearConversationParams {
        set_messages,
        read_file_state,
        loaded_nested_memory_paths,
        store,
        set_conversation_id,
    } = params;

    // CC `conversation.ts:69-74` passes `getAppState` into
    // `executeSessionEndHooks`, which forwards it to `executeHooksOutsideREPL`
    // (`utils/hooks.ts:4119-4125`); that function merges the session hooks for
    // the MAIN session only — `const sessionId = getSessionId()` (`:3040`),
    // hardcoded, with the comment "Use main session ID for outside-REPL hooks".
    // So unlike the Stop/Task sites there is no `agentId ??` arm here. The read
    // happens before `regenerate_session_id`, so it is still the session being
    // cleared. Gate mirrors CC `:1516` + `:1541`.
    let hooks_config = crate::services::hooks::load_hooks_config_with_session_hooks(
        &crate::bootstrap::state::get_session_id(),
    );
    // Execute SessionEnd hooks before clearing (bounded by
    // CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS, default 1.5s)
    let signal = crate::tool::AbortController::timeout(std::time::Duration::from_millis(
        crate::services::hooks::exec::get_session_end_hook_timeout_ms(),
    ));
    crate::services::hooks::lifecycle::execute_session_end_hooks(
        &hooks_config,
        "clear",
        Vec::new(),
        Some(&signal),
    )
    .await;

    // `:87-107`: the tasks as they are once the hooks are done.
    let snapshot = store.get();
    let preserved_agent_ids = collect_preserved_agent_ids(&snapshot.tasks);
    let local_agent_repoints = collect_running_local_agent_repoints(&snapshot.tasks);

    // `:109`, `:119-122`.
    set_messages(Vec::new());
    if let Some(set_conversation_id) = set_conversation_id {
        set_conversation_id();
    }

    crate::commands::clear::clear_session_caches(&preserved_agent_ids);

    // Maps to: CC `conversation.ts:129` `setCwd(getOriginalCwd())` — the cwd
    // state only; the process cwd stays put.
    //
    // Deviation (docs/CWD_STATE_DESIGN.md §8b): CC lets a throw (the original
    // directory no longer exists) escape `clearConversation`, skipping the
    // rest of the clear, and `/clear` reports it as a command error
    // (`processSlashCommand.tsx:935-946`). This function returns nothing to
    // its callers, so the failure is logged, the cwd state is left as it
    // was, and the clear proceeds.
    if let Err(error) =
        crate::utils::shell::set_cwd(&crate::bootstrap::state::get_original_cwd(), None)
    {
        crate::utils::debug::log_for_debugging(&format!(
            "/clear could not reset the cwd to the original cwd: {error}"
        ));
    }
    // `:130-132`.
    read_file_state.clear();
    if let Some(loaded_nested_memory_paths) = loaded_nested_memory_paths {
        loaded_nested_memory_paths.clear();
    }

    apply_clear_conversation_app_state(store);

    crate::utils::plans::clear_all_plan_slugs();

    crate::utils::session_storage::clear_session_metadata();

    let new_session_id = crate::bootstrap::state::regenerate_session_id(true);
    // Update the environment variable so subprocesses use the new session ID.
    // Maps to: CC `commands/clear/conversation.ts:204-207` — gated on
    // `USER_TYPE === 'ant'` (≙ internal Api capability, the established
    // mapping) and on the variable already being present in the spawn env.
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Api,
    ) {
        let mut update = crate::utils::process_env::begin_update();
        if update
            .snapshot()
            .var_os("CLAUDE_CODE_SESSION_ID")
            .is_some_and(|value| !value.is_empty())
        {
            update.set("CLAUDE_CODE_SESSION_ID", &new_session_id);
        }
        update.commit();
    }
    crate::utils::session_storage::reset_session_file_pointer();

    for (task_id, agent_id) in &local_agent_repoints {
        let target = crate::utils::session_storage::get_agent_transcript_path(agent_id);
        let _ = crate::utils::task::disk_output::init_task_output_as_symlink(task_id, target);
    }

    // `:230-238`: re-persist the mode the process is in, whether or not the
    // cleared metadata held one.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
    ) {
        crate::utils::session_storage::save_mode(
            if crate::coordinator::coordinator_mode::is_coordinator_mode() {
                "coordinator"
            } else {
                "normal"
            },
        );
    }
    // CC: getCurrentWorktreeSession() then saveWorktreeState — process session
    // survives clearSessionMetadata; re-stamp for --resume.
    if let Some(ref session) = crate::utils::worktree::get_current_worktree_session() {
        crate::utils::session_storage::save_worktree_state(
            crate::utils::worktree::worktree_session_to_persisted_json(session),
        );
    }

    // Execute SessionStart hooks after clearing (`:245-250`), then update
    // messages with hook results.
    let hook_messages = crate::utils::session_start::process_session_start_hooks(
        "clear",
        Some(&new_session_id),
        None,
        None,
    )
    .await;
    if !hook_messages.is_empty() {
        set_messages(hook_messages);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::use_swarm_permission_poller::{
        PermissionResponseCallback, TEST_PENDING_CALLBACKS_LOCK, clear_pending_callbacks_for_test,
        has_permission_callback, register_permission_callback,
    };
    use crate::tasks::types::TaskStateOther;
    use crate::utils::session_restore::RestoredStandaloneAgentContext;
    use crate::utils::test_env::{FeatureOverrideGuard, PinnedProjectDir, TEST_ENV_LOCK};

    /// `clearConversation` with no REPL around it: no messages, no
    /// conversation id, an empty read cache. The process runtime is up, as
    /// in the CLI: SessionStart loads the plugins on it.
    fn clear(store: &AppStore) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut set_messages = |_: Vec<HookResultMessage>| {};
        crate::services::hooks::block_on_hook_future(clear_conversation(ClearConversationParams {
            set_messages: &mut set_messages,
            read_file_state: &crate::tool::SharedFileStateCache::default(),
            loaded_nested_memory_paths: None,
            store,
            set_conversation_id: None,
        }));
    }

    /// CC `conversation.ts:147-160`: a running foreground shell task the
    /// clear drops has its kill cleanup unregistered, as nobody else will.
    #[test]
    fn clearing_a_running_shell_task_unregisters_its_kill_cleanup() {
        let registration = Arc::new(crate::utils::cleanup_registry::register_cleanup(|| async {}));
        let task = Arc::new(TaskState::LocalShell(
            crate::tasks::local_shell_task::guards::LocalShellTaskState {
                id: "b-clear".to_string(),
                task_type: "local_bash".to_string(),
                status: "running".to_string(),
                description: "sleep".to_string(),
                command: "sleep 30".to_string(),
                result: None,
                notified: false,
                shell_command: None,
                unregister_cleanup: Some(Arc::clone(&registration)),
                last_reported_total_lines: 0,
                is_backgrounded: false,
                agent_id: None,
                tool_use_id: None,
                kind: None,
                start_time_ms: 0,
                end_time_ms: None,
            },
        ));
        kill_partitioned_tasks(vec![("b-clear".to_string(), task)]);
        assert!(!registration.unregister(), "the clear unregistered it");
    }

    #[test]
    fn collect_preserved_agent_ids_keeps_teammates_and_local_agents() {
        let mut tasks = BTreeMap::new();
        tasks.insert(
            "t1".to_string(),
            Arc::new(TaskState::InProcessTeammate(
                crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                    "t1", "worker", "team",
                ),
            )),
        );
        tasks.insert(
            "t2".to_string(),
            Arc::new(TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test(
                    "agent-2", "running",
                ),
            )),
        );
        tasks.insert(
            "t3".to_string(),
            Arc::new(TaskState::Other(TaskStateOther {
                id: "shell-1".into(),
                task_type: "local_bash".into(),
                status: "running".into(),
                description: "fg".into(),
                is_backgrounded: Some(false),
                notified: false,
            })),
        );
        let preserved = collect_preserved_agent_ids(&tasks);
        // CC `:103-104` — the teammate's `identity.agentId`, not its task id.
        assert!(preserved.contains("worker@team"));
        assert!(!preserved.contains("t1"));
        assert!(preserved.contains("agent-2"));
        assert!(!preserved.contains("shell-1"));
        assert!(should_kill_task(tasks.get("t3").unwrap()));
        assert!(!should_kill_task(tasks.get("t2").unwrap()));
    }

    /// CC `conversation.ts:218-224` re-links `task.id`'s output to the
    /// transcript of `task.agentId`, for running preserved agents only.
    #[test]
    fn repoints_pair_the_task_id_with_the_agent_id_of_running_preserved_agents() {
        use crate::tasks::local_agent_task::{
            LocalAgentTaskState, local_agent_task_state_for_test,
        };
        let mut tasks = BTreeMap::new();
        for (key, state) in [
            (
                "running",
                LocalAgentTaskState {
                    agent_id: "agent-of-running".to_string(),
                    ..local_agent_task_state_for_test("task-running", "running")
                },
            ),
            (
                "done",
                local_agent_task_state_for_test("task-done", "completed"),
            ),
            (
                "foreground",
                LocalAgentTaskState {
                    is_backgrounded: false,
                    ..local_agent_task_state_for_test("task-foreground", "running")
                },
            ),
        ] {
            tasks.insert(key.to_string(), Arc::new(TaskState::LocalAgent(state)));
        }
        assert_eq!(
            collect_running_local_agent_repoints(&tasks),
            vec![("task-running".to_string(), "agent-of-running".to_string())]
        );
    }

    #[test]
    fn clear_conversation_kills_foreground_tasks() {
        // clear_conversation regenerates the process-global session id;
        // serialise sibling tests so their id assertions don't race.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let store = AppStore::new(AppState::default(), None);
        store.replace_with(|state| {
            let tasks = Arc::make_mut(&mut state.tasks);
            tasks.insert(
                "fg".to_string(),
                Arc::new(TaskState::Other(TaskStateOther {
                    id: "fg".into(),
                    task_type: "local_bash".into(),
                    status: "running".into(),
                    description: "fg shell".into(),
                    is_backgrounded: Some(false),
                    notified: false,
                })),
            );
            tasks.insert(
                "bg".to_string(),
                Arc::new(TaskState::LocalAgent(
                    crate::tasks::local_agent_task::local_agent_task_state_for_test(
                        "bg", "running",
                    ),
                )),
            );
        });
        clear(&store);
        let tasks = &store.get().tasks;
        assert!(!tasks.contains_key("fg"));
        assert!(tasks.contains_key("bg"));
    }

    #[test]
    fn clear_kills_foreground_agent_without_ghost_notification() {
        // CC conversation.ts:146-165 aborts inside the updater and DROPS the
        // entry; afterwards every updateTaskState on the id is a no-op
        // (framework.ts:55-56), so the abort catch's killAsyncAgent and the
        // notification CAS (LocalAgentTask.tsx:299-312) cannot enqueue a
        // ghost `<task-notification>` nor resurrect the entry.
        let _task_lock = crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK
            .lock()
            .unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        // apply_clear_conversation_app_state prunes the process-global
        // permission-callback registry; hold its lock so sibling tests'
        // registrations survive.
        let _callbacks_lock = TEST_PENDING_CALLBACKS_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = AppStore::new(AppState::default(), None);
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );
        let foreground = format!("agent-{}", uuid::Uuid::new_v4());
        let registration = crate::tasks::local_agent_task::register_agent_foreground(
            crate::tasks::local_agent_task::RegisterAgentForegroundParams {
                agent_id: foreground.clone(),
                description: "fg work".to_string(),
                prompt: "fg".to_string(),
                selected_agent: agent.clone(),
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        // A foreground agent that already failed: still partitioned out, but
        // CC :147 only aborts and unregisters a running task.
        let failed = format!("agent-{}", uuid::Uuid::new_v4());
        let failed_registration = crate::tasks::local_agent_task::register_agent_foreground(
            crate::tasks::local_agent_task::RegisterAgentForegroundParams {
                agent_id: failed.clone(),
                description: "failed work".to_string(),
                prompt: "failed".to_string(),
                selected_agent: agent.clone(),
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        crate::tasks::local_agent_task::fail_agent_task(&failed, "boom", &store);
        let background = format!("agent-{}", uuid::Uuid::new_v4());
        crate::tasks::local_agent_task::register_async_agent(
            crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                agent_id: background.clone(),
                description: "bg work".to_string(),
                prompt: "bg".to_string(),
                selected_agent: agent,
                tool_use_id: None,
            },
            &store,
        );
        assert!(store.get().tasks.contains_key(&foreground));
        // The controller is a clone of the stored one (same abort flag), so it
        // observes the /clear abort.
        let foreground_task =
            crate::tasks::local_agent_task::get_local_agent_task(&foreground, &store).unwrap();
        let foreground_abort = foreground_task.abort_controller;
        let foreground_cleanup = foreground_task
            .unregister_cleanup
            .expect("a foreground agent registers its kill cleanup");
        let failed_abort = crate::tasks::local_agent_task::get_local_agent_task(&failed, &store)
            .unwrap()
            .abort_controller;
        let background_cleanup =
            crate::tasks::local_agent_task::get_local_agent_task(&background, &store)
                .unwrap()
                .unregister_cleanup
                .expect("an async agent registers its kill cleanup");
        drop(registration);
        drop(failed_registration);

        apply_clear_conversation_app_state(&store);

        // The foreground agent: aborted (CC :155-157), kill cleanup
        // unregistered (CC :158-160), AppState entry gone.
        assert!(
            foreground_abort.is_aborted(),
            "CC conversation.ts:155-157 — the partition aborts the controller"
        );
        assert!(
            !foreground_cleanup.unregister(),
            "CC conversation.ts:158-160 — the partition unregisters the kill cleanup"
        );
        assert!(
            !store.get().tasks.contains_key(&foreground),
            "AppState entry dropped by the partition"
        );
        // The failed foreground agent: dropped without an abort.
        assert!(
            !failed_abort.is_aborted(),
            "CC :147 — only a running task is aborted"
        );
        assert!(!store.get().tasks.contains_key(&failed));
        // Backgrounded agents are preserved, not killed (CC shouldKillTask).
        assert_eq!(
            crate::tasks::local_agent_task::get_local_agent_task(&background, &store)
                .unwrap()
                .status,
            "running"
        );
        assert!(
            background_cleanup.unregister(),
            "a preserved agent keeps its kill cleanup"
        );

        // Simulate the later abort catch: killAsyncAgent + the notification
        // CAS must both be no-ops on the removed id.
        assert!(!crate::tasks::local_agent_task::kill_async_agent(
            &foreground,
            &store
        ));
        crate::tasks::local_agent_task::enqueue_agent_notification(
            crate::tasks::local_agent_task::EnqueueAgentNotificationParams {
                task_id: &foreground,
                status: "killed",
                error: None,
                final_message: None,
                usage: None,
                worktree: None,
                store: &store,
            },
        );
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            0,
            "no ghost task-notification reaches the post-clear session"
        );
        assert!(
            !store.get().tasks.contains_key(&foreground),
            "nothing resurrects the entry"
        );

        for id in [&foreground, &failed, &background] {
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[test]
    fn clear_conversation_regenerates_session_and_preserves_callbacks() {
        // Outermost: session id is process-global state; see TEST_ENV_LOCK's
        // contract. Keeps parallel session-mutating tests (bootstrap::state)
        // from clobbering the id between clear_conversation and the asserts.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _lock = TEST_PENDING_CALLBACKS_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_pending_callbacks_for_test();

        let before = crate::bootstrap::state::get_session_id();
        let store = AppStore::new(AppState::default(), None);
        store.replace_with(|state| {
            // CC conversation.ts:181-188 preserves the reload dependency.
            Arc::make_mut(&mut state.mcp).plugin_reconnect_key = 7;
            state.auth_version = 3;
            Arc::make_mut(&mut state.tasks).insert(
                "t1".to_string(),
                Arc::new(TaskState::InProcessTeammate(
                    crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                        "t1", "keep", "team",
                    ),
                )),
            );
            state.pending_worker_request = Some(Arc::new(
                crate::hooks::use_inbox_poller::PendingWorkerRequest {
                    tool_name: "Bash".into(),
                    tool_use_id: "toolu".into(),
                    description: "x".into(),
                },
            ));
            state.standalone_agent_context = Some(RestoredStandaloneAgentContext {
                name: "renamed".into(),
                color: None,
            });
            state.foregrounded_task_id = Some("t1".to_string());
            state.pending_sandbox_request = Some(Arc::new(
                crate::hooks::use_inbox_poller::PendingSandboxRequest {
                    request_id: "sandbox-1".into(),
                    host: "example.com".into(),
                },
            ));
        });
        let inbox_before = Arc::clone(&store.get().inbox);
        let worker_sandbox_before = Arc::clone(&store.get().worker_sandbox_permissions);

        register_permission_callback(PermissionResponseCallback {
            request_id: "perm-keep".into(),
            tool_use_id: "toolu".into(),
            on_allow: Arc::new(|_, _, _| {}),
            on_reject: Arc::new(|_| {}),
        });

        clear(&store);
        assert_ne!(crate::bootstrap::state::get_session_id(), before);
        assert_eq!(
            crate::bootstrap::state::get_parent_session_id().as_deref(),
            Some(before.as_str())
        );
        assert!(has_permission_callback("perm-keep"));
        // CC's updater (`conversation.ts:168-190`) resets five fields and
        // spreads the rest of `prev`: the pending worker and sandbox
        // requests, the foregrounded task id, the inbox and the worker
        // sandbox permissions keep their values.
        assert!(store.get().pending_worker_request.is_some());
        assert!(store.get().pending_sandbox_request.is_some());
        assert_eq!(store.get().foregrounded_task_id.as_deref(), Some("t1"));
        assert!(Arc::ptr_eq(&store.get().inbox, &inbox_before));
        assert!(Arc::ptr_eq(
            &store.get().worker_sandbox_permissions,
            &worker_sandbox_before
        ));
        assert!(store.get().standalone_agent_context.is_none());
        assert_eq!(store.get().mcp.plugin_reconnect_key, 7);
        assert_eq!(store.get().auth_version, 3);
        clear_pending_callbacks_for_test();
    }

    #[test]
    fn clear_conversation_resets_attribution_and_repersists_worktree_session() {
        // clear_conversation regenerates the process-global session id;
        // serialise sibling tests so their id assertions don't race.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::worktree::restore_worktree_session(Some(
            crate::utils::worktree::WorktreeSession {
                original_cwd: "/repo".into(),
                worktree_path: "/repo/.claude/worktrees/wt".into(),
                worktree_name: "wt".into(),
                session_id: "sess-old".into(),
                ..crate::utils::worktree::WorktreeSession::default()
            },
        ));
        let store = AppStore::new(AppState::default(), None);
        store.replace_with(|state| {
            Arc::make_mut(&mut state.attribution).prompt_count = 7;
        });
        clear(&store);
        assert_eq!(store.get().attribution.prompt_count, 0);
        let meta = crate::utils::session_storage::get_current_session_metadata();
        assert!(meta.worktree_session.is_some());
        assert_eq!(
            meta.worktree_session
                .as_ref()
                .and_then(|v| v.get("worktreePath"))
                .and_then(|v| v.as_str()),
            Some("/repo/.claude/worktrees/wt")
        );
        // Live process session still present (CC getCurrentWorktreeSession).
        assert!(crate::utils::worktree::get_current_worktree_session().is_some());
        crate::utils::worktree::restore_worktree_session(None);
    }

    #[test]
    fn clear_conversation_clears_metadata_and_resets_file_pointer() {
        crate::utils::session_storage::set_current_session_metadata_for_test(
            Some("My Session"),
            Some("bug"),
            Some("Renamed"),
            Some(std::path::PathBuf::from("/tmp/old-session.jsonl")),
        );
        crate::utils::session_storage::save_mode("normal");

        let store = AppStore::new(AppState::default(), None);
        clear(&store);

        let meta = crate::utils::session_storage::get_current_session_metadata();
        assert!(meta.custom_title.is_none());
        assert!(meta.tag.is_none());
        assert!(meta.agent_name.is_none());
        // Cleared with the rest; the production build re-stamps no mode.
        assert_eq!(meta.mode, None);
        assert!(crate::utils::session_storage::current_session_file_for_test().is_none());
    }

    /// CC `conversation.ts:230-238`: under the COORDINATOR_MODE build feature
    /// the new session is stamped with the mode the process is in, `normal`
    /// included, though the cleared metadata held none; the production
    /// build, with the feature off, stamps nothing.
    #[test]
    fn clear_stamps_the_mode_the_process_is_in() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let store = AppStore::new(AppState::default(), None);
        let modes = |store: &AppStore| {
            let mut modes = Vec::new();
            for coordinator in [false, true] {
                let _mode = if coordinator {
                    crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_COORDINATOR_MODE", "1")
                } else {
                    crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_COORDINATOR_MODE")
                };
                crate::utils::session_storage::clear_session_metadata();
                clear(store);
                modes.push(crate::utils::session_storage::get_current_session_metadata().mode);
            }
            modes
        };
        // The production build (`build.ts:115`, `COORDINATOR_MODE: isDev`)
        // stamps nothing.
        let production = modes(&store);
        let dev = {
            let _feature = FeatureOverrideGuard::set(
                crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
                true,
            );
            modes(&store)
        };
        crate::utils::session_storage::clear_session_metadata();
        assert_eq!(production, [None, None]);
        assert_eq!(
            dev,
            [Some("normal".to_string()), Some("coordinator".to_string())]
        );
    }

    /// CC `conversation.ts:129` `setCwd(getOriginalCwd())`: `/clear` drops a
    /// main-thread `cd` by writing the cwd state back to the original cwd; it
    /// does not chdir the process.
    #[test]
    fn clear_conversation_matches_official_set_cwd_to_original() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-clear-cwd-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let root = root.canonicalize().unwrap();
        let _project = PinnedProjectDir::at(&root);
        crate::bootstrap::state::set_cwd_state(root.join("sub"));
        let process_cwd = std::env::current_dir().unwrap();

        let store = AppStore::new(AppState::default(), None);
        clear(&store);

        let observed = (
            crate::bootstrap::state::get_cwd_state(),
            std::env::current_dir().unwrap(),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(observed, (root, process_cwd));
    }

    /// CC `conversation.ts:66-74`: the SessionEnd run is bounded by
    /// `CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS` as a whole, over a hook's own
    /// longer `timeout`: the hook is cancelled before it writes its marker.
    #[cfg(not(windows))]
    #[test]
    fn clear_bounds_its_session_end_hooks_by_the_session_end_budget() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-clear-session-end-budget-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let _project = PinnedProjectDir::at(&root);
        let marker = root.join("hook-finished");
        let _vars = [
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            crate::utils::test_env::EnvVarGuard::set(
                "CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS",
                "100",
            ),
        ];
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "SessionEnd": [{"matcher": "clear", "hooks": [{
                        "type": "command",
                        "command": format!("sleep 2; touch '{}'", marker.display()),
                        "timeout": 60
                    }]}]
                })),
                ..crate::utils::settings::SettingsJson::default()
            },
            None,
            false,
        );

        let store = AppStore::new(AppState::default(), None);
        // A run the budget does not end waits for the hook, which writes the
        // marker before the clear returns; a cancelled hook's shell is
        // killed before it gets there.
        clear(&store);

        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        let finished = marker.exists();
        let _ = std::fs::remove_dir_all(&root);
        assert!(!finished, "the SessionEnd hook ran past the budget");
    }
}
