//! Backgrounding the main session query.
//!
//! Maps to: CC `tasks/LocalMainSessionTask.ts:1-479`.
//!
//! When the user backgrounds the running query, the session keeps running
//! detached, the UI clears to a fresh prompt, and a notification is enqueued
//! when the query completes. Main-session tasks reuse the `LocalAgentTaskState`
//! structure with `agentType: 'main-session'` (CC `:54-57`) and live in
//! `AppState.tasks` as `TaskState::LocalAgent`.
//!
//! [`start_background_session`] (CC `:338-479`) runs the independent query
//! that feeds the task. Its caller is the REPL's backgrounding action (CC
//! `screens/REPL.tsx:3332-3428`), which CC 2.1.88 reaches only through a
//! branch its build turns off (`SessionBackgroundHint.tsx:64-79`).

use crate::constants::xml::{
    OUTPUT_FILE_TAG, STATUS_TAG, SUMMARY_TAG, TASK_ID_TAG, TASK_NOTIFICATION_TAG, TOOL_USE_ID_TAG,
};
use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::local_agent_task::{self, LocalAgentTaskState};
use crate::tasks::types::TaskState;
use crate::tool::AbortController;
use crate::tools::agent_tool::load_agents_dir::{AgentDefinition, AgentDefinitionSource};
use std::sync::Arc;

/// Maps to: CC `LocalMainSessionTask.ts:62-67` `DEFAULT_MAIN_SESSION_AGENT` —
/// the fallback definition when no `--agent` definition is provided.
fn default_main_session_agent() -> AgentDefinition {
    let mut agent = AgentDefinition::new(
        "main-session",
        "Main session query",
        AgentDefinitionSource::UserSettings,
    );
    // CC `getSystemPrompt: () => ''`.
    agent.system_prompt = Some(String::new());
    agent
}

const TASK_ID_ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Maps to: CC `LocalMainSessionTask.ts:73-82` `generateMainSessionTaskId` —
/// 's' prefix distinguishes main-session tasks from agent tasks ('a').
pub fn generate_main_session_task_id() -> String {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).expect("OS randomness is required for secure task IDs");
    let mut id = String::with_capacity(9);
    id.push('s');
    for byte in random {
        id.push(TASK_ID_ALPHABET[byte as usize % TASK_ID_ALPHABET.len()] as char);
    }
    id
}

/// CC `registerMainSessionTask` returns `{ taskId, abortSignal }`; the Rust
/// [`AbortController`] carries both halves.
#[derive(Clone, Debug)]
pub struct MainSessionTaskRegistration {
    pub task_id: String,
    pub abort_controller: AbortController,
}

/// Maps to: CC `LocalMainSessionTask.ts:94-162` `registerMainSessionTask`;
/// `store` is its `setAppState`.
pub fn register_main_session_task(
    description: &str,
    store: &AppStore,
    main_thread_agent_definition: Option<AgentDefinition>,
    existing_abort_controller: Option<AbortController>,
) -> MainSessionTaskRegistration {
    let task_id = generate_main_session_task_id();

    // CC `:107-110` — link output to an isolated per-task transcript file
    // (same layout as sub-agents), NOT the main session transcript: writing
    // there from a background query after /clear would corrupt the post-clear
    // conversation. The isolated path lets this task survive /clear via the
    // symlink re-link in clearConversation.
    let transcript_path = crate::utils::session_storage::get_agent_transcript_path(&task_id);
    let output_file =
        crate::utils::task::disk_output::init_task_output_as_symlink(&task_id, transcript_path)
            .unwrap_or_else(|_| crate::utils::task::disk_output::get_task_output_path(&task_id))
            .display()
            .to_string();

    // CC `:112-114` — reuse the active query's controller when provided, so
    // aborting the task aborts the actual query.
    let abort_controller = existing_abort_controller.unwrap_or_default();
    // CC `:116-122` — on process exit the entry is removed, not killed.
    let unregister_cleanup = {
        let task_id = task_id.clone();
        let store = store.clone();
        std::sync::Arc::new(crate::utils::cleanup_registry::register_cleanup(
            move || {
                let task_id = task_id.clone();
                let store = store.clone();
                async move {
                    crate::utils::task::framework::remove_task(&task_id, &store);
                }
            },
        ))
    };
    // CC `:124-125`.
    let selected_agent = main_thread_agent_definition.unwrap_or_else(default_main_session_agent);

    // CC `:128-145` — LocalAgentTaskState with agentType 'main-session',
    // already backgrounded (`isBackgrounded: true`, `:141`).
    let state = LocalAgentTaskState {
        task_id: task_id.clone(),
        task_type: "local_agent".to_string(),
        status: "running".to_string(),
        agent_id: task_id.clone(),
        prompt: description.to_string(),
        agent_type: "main-session".to_string(),
        description: description.to_string(),
        model: None,
        selected_agent: Some(selected_agent),
        error: None,
        result: None,
        progress: None,
        retrieved: false,
        messages: Vec::new(),
        last_reported_tool_count: 0,
        last_reported_token_count: 0,
        is_backgrounded: true,
        pending_messages: Vec::new(),
        retain: false,
        disk_loaded: false,
        start_time_ms: crate::utils::task::framework::now_ms(),
        end_time_ms: None,
        tool_use_id: None,
        output_file,
        abort_controller: abort_controller.clone(),
        unregister_cleanup: Some(unregister_cleanup),
        notified: false,
        evict_after: None,
    };
    // CC `:150` `registerTask(taskState, setAppState)`.
    crate::utils::task::framework::register_task(TaskState::LocalAgent(state), store);

    MainSessionTaskRegistration {
        task_id,
        abort_controller,
    }
}

/// Maps to: CC `LocalMainSessionTask.ts:168-219` `completeMainSessionTask` —
/// called when the backgrounded query finishes; `store` is its `setAppState`.
pub fn complete_main_session_task(task_id: &str, success: bool, store: &AppStore) {
    // CC `:173-174` — non-running no-ops leave wasBackgrounded true so the
    // notification CAS still runs (and is suppressed by `notified`).
    let mut was_backgrounded = true;
    let mut tool_use_id: Option<String> = None;
    let mut cleanup = None;
    local_agent_task::update_task_state(task_id, store, |task| {
        if task.status != "running" {
            return None;
        }
        was_backgrounded = task.is_backgrounded;
        tool_use_id = task.tool_use_id.clone();
        // CC `:185` `task.unregisterCleanup?.()`.
        cleanup = task.unregister_cleanup.clone();
        Some(LocalAgentTaskState {
            status: if success { "completed" } else { "failed" }.to_string(),
            end_time_ms: Some(crate::utils::task::framework::now_ms()),
            // CC `:191` — keep only the last accumulated message.
            messages: task.messages.last().cloned().into_iter().collect(),
            ..task.clone()
        })
    });
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }

    // CC `:195` `void evictTaskOutput(taskId)` not performed. CC DOES call
    // it on both families — local_agent terminal transitions
    // (LocalAgentTask.tsx:386/:532/:562) and main-session (:195) — so this is
    // NOT a CC-precedent omission: it is justified only by the Rust
    // `evict_task_output` being a no-op stub (utils/task/disk_output.rs:
    // `Ok(())`), so the call would do nothing. Revisit when the stub gains a
    // body.

    if was_backgrounded {
        // CC `:199-206` — still backgrounded: enqueue the notification.
        enqueue_main_session_notification(
            task_id,
            "Background session",
            success,
            store,
            tool_use_id.as_deref(),
        );
    } else {
        // CC `:207-218` — foregrounded: user is watching, no XML
        // notification, but set notified so eviction guards pass, and the
        // SDK still sees the task close.
        // CC `:213` — an unconditional new object.
        local_agent_task::update_task_state(task_id, store, |task| {
            Some(LocalAgentTaskState {
                notified: true,
                ..task.clone()
            })
        });
        crate::utils::sdk_event_queue::emit_task_terminated_sdk(
            task_id,
            if success {
                crate::utils::sdk_event_queue::SdkTaskStatus::Completed
            } else {
                crate::utils::sdk_event_queue::SdkTaskStatus::Failed
            },
            crate::utils::sdk_event_queue::TaskTerminatedSdkOptions {
                tool_use_id: tool_use_id.clone(),
                summary: Some("Background session".to_string()),
                ..Default::default()
            },
        );
    }
}

/// Maps to: CC `LocalMainSessionTask.ts:224-263`
/// `enqueueMainSessionNotification`. Unlike LocalAgentTask's
/// `enqueueAgentNotification`, CC does NOT abort speculation here.
fn enqueue_main_session_notification(
    task_id: &str,
    description: &str,
    success: bool,
    store: &AppStore,
    tool_use_id: Option<&str>,
) {
    // CC `:231-243` — atomic check-and-set on notified.
    let mut should_enqueue = false;
    local_agent_task::update_task_state(task_id, store, |task| {
        if task.notified {
            return None;
        }
        should_enqueue = true;
        Some(LocalAgentTaskState {
            notified: true,
            ..task.clone()
        })
    });
    if !should_enqueue {
        return;
    }

    let status = if success { "completed" } else { "failed" };
    // CC `:245-248`.
    let summary = format!("Background session \"{description}\" {status}");
    let tool_use_id_line = tool_use_id
        .map(|id| format!("\n<{TOOL_USE_ID_TAG}>{id}</{TOOL_USE_ID_TAG}>"))
        .unwrap_or_default();
    let output_path = crate::utils::task::disk_output::get_task_output_path(task_id)
        .display()
        .to_string();
    // CC `:255-260`.
    let message = format!(
        "<{TASK_NOTIFICATION_TAG}>\n<{TASK_ID_TAG}>{task_id}</{TASK_ID_TAG}>{tool_use_id_line}\n<{OUTPUT_FILE_TAG}>{output_path}</{OUTPUT_FILE_TAG}>\n<{STATUS_TAG}>{status}</{STATUS_TAG}>\n<{SUMMARY_TAG}>{summary}</{SUMMARY_TAG}>\n</{TASK_NOTIFICATION_TAG}>"
    );
    local_agent_task::enqueue_agent_notification_xml(message);
}

/// Maps to: CC `LocalMainSessionTask.ts:270-302` `foregroundMainSessionTask`
/// — mark the task foregrounded so its output appears in the main view; the
/// background query keeps running. Returns the task's accumulated messages,
/// or `None` when the id is not a local_agent entry.
pub fn foreground_main_session_task(
    task_id: &str,
    store: &AppStore,
) -> Option<Vec<crate::types::message::Message>> {
    store.set_state(|prev| {
        // CC `:277-280` — `if (!task || task.type !== 'local_agent') return prev`.
        let Some(task) = prev
            .tasks
            .get(task_id)
            .and_then(|task| local_agent_task::is_local_agent_task(task))
        else {
            return UpdateDecision::Same(None);
        };
        // CC `:282`.
        let messages = task.messages.clone();
        // CC `:284-288` — restore the previous foregrounded task to
        // background when it is a different local_agent task.
        let restore_prev = prev
            .foregrounded_task_id
            .as_deref()
            .filter(|prev_id| *prev_id != task_id)
            .and_then(|prev_id| prev.tasks.get(prev_id))
            .and_then(|prev_task| local_agent_task::is_local_agent_task(prev_task))
            .map(|prev_task| LocalAgentTaskState {
                is_backgrounded: true,
                ..prev_task.clone()
            });
        let foregrounded = LocalAgentTaskState {
            is_backgrounded: false,
            ..task.clone()
        };
        let mut next = (**prev).clone();
        // CC `:292` — `foregroundedTaskId: taskId`.
        next.foregrounded_task_id = Some(task_id.to_string());
        let tasks = Arc::make_mut(&mut next.tasks);
        // CC `:295` — `[prevId]: {...prevTask, isBackgrounded: true}`.
        if let Some(restored) = restore_prev {
            tasks.insert(
                restored.task_id.clone(),
                Arc::new(TaskState::LocalAgent(restored)),
            );
        }
        // CC `:296` — `[taskId]: {...task, isBackgrounded: false}`.
        tasks.insert(
            task_id.to_string(),
            Arc::new(TaskState::LocalAgent(foregrounded)),
        );
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: Some(messages),
        }
    })
}

/// Maps to: CC `LocalMainSessionTask.ts:307-322` `isMainSessionTask` — a
/// local_agent task whose agentType is 'main-session' (vs a regular agent).
pub fn is_main_session_task(task: &LocalAgentTaskState) -> bool {
    task.task_type == "local_agent" && task.agent_type == "main-session"
}

/// Maps to: CC `LocalMainSessionTask.ts:324-325` — the recent activities
/// kept for display. CC's private `ToolActivity` (`:327-330`, `{toolName,
/// input}`) is what the task's `progress.recentActivities` holds, so the
/// entries are `local_agent_task::ToolActivity` with those two fields set.
const MAX_RECENT_ACTIVITIES: usize = 5;

/// Maps to: CC `LocalMainSessionTask.ts:338-479` `startBackgroundSession`: a
/// fresh background session with `messages` — an independent query on
/// `query_params` with those messages, registered as a main-session task
/// whose progress and messages it keeps current; the caller's foreground
/// query runs on as before. Returns the task id.
pub fn start_background_session(
    messages: Vec<crate::types::message::Message>,
    query_params: crate::query::QueryParams,
    description: &str,
    store: &AppStore,
    agent_definition: Option<AgentDefinition>,
) -> String {
    start_background_session_with_deps(
        messages,
        query_params,
        description,
        store,
        agent_definition,
        crate::query::deps::production_deps(),
    )
    .0
}

/// [`start_background_session`] on the given query deps, the seam its tests
/// drive the model through; it also returns the session's task on the
/// process runtime, which they wait for.
pub(crate) fn start_background_session_with_deps<D: crate::query::deps::QueryDeps>(
    messages: Vec<crate::types::message::Message>,
    query_params: crate::query::QueryParams,
    description: &str,
    store: &AppStore,
    agent_definition: Option<AgentDefinition>,
    deps: D,
) -> (String, Option<tokio::task::JoinHandle<()>>) {
    // CC `:351-355`.
    let MainSessionTaskRegistration {
        task_id,
        abort_controller,
    } = register_main_session_task(description, store, agent_definition, None);

    // CC `:357-362`: the pre-backgrounding conversation goes to the task's
    // isolated transcript at once, so TaskOutput shows the context; the
    // later messages follow one by one (`:413-419`).
    let sidechain =
        crate::utils::session_storage::SidechainTranscriptRecorder::start(&task_id, &messages);

    // CC `:364-373`. CC wraps the session in this context so a skill it
    // invokes is scoped to the task's agent id (`SkillTool.ts:1088-1093`,
    // `processSlashCommand.tsx:1198-1203`) and survives `/clear`; the port
    // scopes skills by `ToolUseContext.agent_id` instead
    // (`process_slash_command.rs`), which is the main thread's here, so that
    // effect is not reproduced (registered).
    let agent_context = crate::utils::agent_context::AgentContext::Subagent(
        crate::utils::agent_context::SubagentContext {
            agent_id: task_id.clone(),
            parent_session_id: None,
            subagent_name: Some("main-session".to_string()),
            is_built_in: Some(true),
            invoking_request_id: None,
            invocation_kind: None,
            invocation_emitted: false,
        },
    );

    // CC `void runWithAgentContext(...)` (`:375`): the session outlives the
    // turn that started it, so it runs on the process runtime, with the
    // caller's async-context stores carried over (PORTING A3, A5).
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        // CC's `catch` (`:472-475`) for a session that cannot start at all.
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "background session {task_id}: no process runtime to run it on"
        )));
        complete_main_session_task(&task_id, false, store);
        return (task_id, None);
    };
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let run = BackgroundSessionRun {
        task_id: task_id.clone(),
        description: description.to_string(),
        store: store.clone(),
        abort_controller,
        sidechain,
    };
    let session = runtime.spawn(async_context.scope(async move {
        crate::utils::agent_context::run_with_agent_context(agent_context, || {
            run.drive(messages, query_params, deps)
        })
        .await;
    }));
    (task_id, Some(session))
}

/// What one background session's loop owns.
struct BackgroundSessionRun {
    task_id: String,
    description: String,
    store: AppStore,
    abort_controller: AbortController,
    sidechain: crate::utils::session_storage::SidechainTranscriptRecorder,
}

impl BackgroundSessionRun {
    /// CC `:376-476`: the query loop, then the task's completion.
    async fn drive<D: crate::query::deps::QueryDeps>(
        mut self,
        messages: Vec<crate::types::message::Message>,
        mut query_params: crate::query::QueryParams,
        deps: D,
    ) {
        // CC `query({messages: bgMessages, ...queryParams})` (`:383-386`).
        // CC's `query()` takes no input to process; the port's runs its
        // at-mention attachments for a prompt's input, which the foreground
        // turn already did.
        let mut bg_messages = messages;
        query_params.input = String::new();
        query_params.messages = Vec::new();
        query_params.model_messages = bg_messages.clone();
        // CC's `for await` drives an async generator: the pull transport
        // resumes the query only once a yield is handled, returns a thrown
        // error as the terminal's exception, and stops the query when closed,
        // as leaving the loop returns the generator. `spawn_query_generator`
        // hydrates an empty tool pool synchronously (PORTING A4), so it is
        // handed off the runtime with the stores carried (A5).
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        let handle = match tokio::task::spawn_blocking(move || {
            async_context.sync_scope(|| crate::query::spawn_query_generator(query_params, deps))
        })
        .await
        {
            Ok(handle) => handle,
            Err(error) => {
                self.fail(&error.to_string());
                return;
            }
        };
        let advance = || {
            if let Some(resume) = &handle.resume {
                resume.advance();
            }
        };
        let close = || {
            if let Some(resume) = &handle.resume {
                resume.close();
            }
            handle.events.close();
        };

        let mut recent_activities = Vec::<local_agent_task::ToolActivity>::new();
        let mut tool_count = 0usize;
        let mut token_count = 0u64;
        let outcome = loop {
            let Ok(event) = handle.events.recv().await else {
                break Err("the query ended without returning".to_string());
            };
            let message = match event {
                // The generator's return value, not a yield; an exception is
                // CC's throw (`:472-475`).
                crate::query::QueryEvent::Terminal(terminal) => {
                    break terminal.exception.map_or(Ok(()), Err);
                }
                // Not a yield either: CC writes `message_delta`'s usage and
                // stop reason onto the last yielded assistant in place
                // (`claude.ts:2244-2248`), the object `bgMessages`, the task
                // and the transcript write share.
                crate::query::QueryEvent::AssistantDelta {
                    uuid,
                    stop_reason,
                    usage,
                } => {
                    crate::tools::agent_tool::run_agent::apply_assistant_delta_to_agent_messages(
                        &mut bg_messages,
                        &uuid,
                        stop_reason.clone(),
                        usage.clone(),
                    );
                    self.sidechain
                        .apply_assistant_delta(&uuid, stop_reason, usage);
                    self.publish(&bg_messages, token_count, tool_count, &recent_activities);
                    advance();
                    continue;
                }
                // Callbacks, not yields.
                crate::query::QueryEvent::StreamingToolUseStarted { .. }
                | crate::query::QueryEvent::SetInProgressToolUse { .. } => {
                    advance();
                    continue;
                }
                crate::query::QueryEvent::Message(message)
                | crate::query::QueryEvent::ModelMessage(message) => Some(message),
                _ => None,
            };

            // CC `:387-401`: a yield after the abort leaves the loop, so the
            // completion is not reached. The `chat:killAgents` path has
            // already marked the task notified and emitted; the stopTask path
            // has not.
            if self.abort_controller.is_aborted() {
                let mut already_notified = false;
                local_agent_task::update_task_state(&self.task_id, &self.store, |task| {
                    already_notified = task.notified;
                    (!already_notified).then(|| LocalAgentTaskState {
                        notified: true,
                        ..task.clone()
                    })
                });
                if !already_notified {
                    crate::utils::sdk_event_queue::emit_task_terminated_sdk(
                        &self.task_id,
                        crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
                        crate::utils::sdk_event_queue::TaskTerminatedSdkOptions {
                            summary: Some(self.description.clone()),
                            ..Default::default()
                        },
                    );
                }
                close();
                self.sidechain.flush();
                return;
            }

            // CC `:403-409`: user, assistant and system messages only.
            let Some(message) = message.filter(|message| {
                matches!(
                    message,
                    crate::types::message::Message::User(_)
                        | crate::types::message::Message::Assistant(_)
                        | crate::types::message::Message::System(_)
                )
            }) else {
                advance();
                continue;
            };
            bg_messages.push(message.clone());
            // CC `:413-419`: each message written as it comes, chained to the
            // last.
            self.sidechain.record(&message);

            // CC `:421-437`.
            if let crate::types::message::Message::Assistant(assistant) = &message {
                for block in &assistant.content {
                    match block {
                        crate::types::message::AssistantContent::Text(text) => {
                            token_count = token_count.saturating_add(
                                crate::services::token_estimation::rough_token_count_estimation(
                                    text,
                                )
                                .max(0) as u64,
                            );
                        }
                        crate::types::message::AssistantContent::ToolUse(tool_use) => {
                            tool_count += 1;
                            recent_activities.push(local_agent_task::ToolActivity {
                                tool_name: tool_use.name.clone(),
                                input: tool_use.input.clone(),
                                activity_description: None,
                                is_search: false,
                                is_read: false,
                            });
                            if recent_activities.len() > MAX_RECENT_ACTIVITIES {
                                recent_activities.remove(0);
                            }
                        }
                        _ => {}
                    }
                }
            }

            self.publish(&bg_messages, token_count, tool_count, &recent_activities);
            advance();
        };
        close();

        match outcome {
            // CC `:471`.
            Ok(()) => {
                self.sidechain.flush();
                complete_main_session_task(&self.task_id, true, &self.store);
            }
            Err(error) => self.fail(&error),
        }
    }

    /// CC's `catch` (`:472-475`): the error logged, the task failed.
    fn fail(mut self, error: &str) {
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "background session {}: {error}",
            self.task_id
        )));
        self.sidechain.flush();
        complete_main_session_task(&self.task_id, false, &self.store);
    }

    /// CC `:439-468`: the task takes the counts and the messages, unless
    /// neither changed. The recent activities are replaced only when the
    /// tool count moved. CC's task shares the `bgMessages` array, so it sees
    /// every message as it is pushed; the store here holds a copy, which is
    /// written whenever it differs.
    fn publish(
        &self,
        bg_messages: &[crate::types::message::Message],
        token_count: u64,
        tool_count: usize,
        recent_activities: &[local_agent_task::ToolActivity],
    ) {
        local_agent_task::update_task_state(&self.task_id, &self.store, |task| {
            let prev = task.progress.as_ref();
            if prev.is_some_and(|prev| {
                prev.token_count == token_count && prev.tool_use_count == tool_count
            }) && task.messages == bg_messages
            {
                return None;
            }
            let recent_activities = match prev {
                Some(prev) if prev.tool_use_count == tool_count => prev.recent_activities.clone(),
                _ => recent_activities.to_vec(),
            };
            Some(LocalAgentTaskState {
                progress: Some(local_agent_task::AgentProgress {
                    token_count,
                    tool_use_count: tool_count,
                    recent_activities,
                    ..Default::default()
                }),
                messages: bg_messages.to_vec(),
                ..task.clone()
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK;

    fn store() -> AppStore {
        AppStore::new(AppState::default(), None)
    }

    fn entry(store: &AppStore, task_id: &str) -> LocalAgentTaskState {
        local_agent_task::get_local_agent_task(task_id, store)
            .unwrap_or_else(|| panic!("expected a local_agent entry for {task_id}"))
    }

    #[test]
    fn register_complete_and_notification_follow_official_lifecycle() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = store();

        let registration = register_main_session_task("finish the refactor", &store, None, None);
        assert!(registration.task_id.starts_with('s'));
        assert_eq!(registration.task_id.len(), 9);
        let task = entry(&store, &registration.task_id);
        assert!(is_main_session_task(&task));
        assert_eq!(task.agent_type, "main-session");
        assert!(task.is_backgrounded, "CC :141 — already backgrounded");
        assert_eq!(
            task.selected_agent.as_ref().unwrap().when_to_use,
            "Main session query"
        );
        assert_eq!(task.task_type, "local_agent");
        assert_eq!(task.status, "running");

        // CC :168-219 — completed backgrounded session enqueues the
        // Background session notification exactly once.
        complete_main_session_task(&registration.task_id, true, &store);
        let task = entry(&store, &registration.task_id);
        assert_eq!(task.status, "completed");
        assert!(task.notified);
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            1
        );
        let queued = crate::utils::message_queue_manager::dequeue(|_| true).unwrap();
        assert!(
            queued
                .value
                .contains("Background session \"Background session\" completed")
        );
        assert!(queued.value.contains(&registration.task_id));

        // Duplicate terminal transition stays suppressed by the CAS.
        complete_main_session_task(&registration.task_id, true, &store);
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            0
        );

        let _ = crate::utils::task::disk_output::cleanup_task_output(&registration.task_id);
        crate::utils::message_queue_manager::clear_command_queue();
    }

    #[test]
    fn foreground_flip_swaps_backgrounded_state_and_suppresses_notification() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = store();

        let first = register_main_session_task("first", &store, None, None);
        let second = register_main_session_task("second", &store, None, None);

        // CC :270-302 — foreground the first task.
        assert!(foreground_main_session_task(&first.task_id, &store).is_some());
        assert_eq!(
            store.get().foregrounded_task_id.as_deref(),
            Some(first.task_id.as_str())
        );
        assert!(!entry(&store, &first.task_id).is_backgrounded);

        // Foregrounding the second restores the first to background (CC :284-295).
        assert!(foreground_main_session_task(&second.task_id, &store).is_some());
        assert!(entry(&store, &first.task_id).is_backgrounded);
        assert!(!entry(&store, &second.task_id).is_backgrounded);

        // CC :199-218 — a foregrounded completion sets notified WITHOUT an
        // XML notification, and closes the task for the SDK instead.
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        complete_main_session_task(&second.task_id, false, &store);
        let closed = crate::utils::sdk_event_queue::drain_sdk_events();
        assert_eq!(closed.len(), 1, "{closed:#?}");
        assert_eq!(closed[0]["subtype"], "task_notification");
        assert_eq!(closed[0]["task_id"], second.task_id.as_str());
        assert_eq!(closed[0]["status"], "failed");
        assert_eq!(closed[0]["summary"], "Background session");
        let task = entry(&store, &second.task_id);
        assert_eq!(task.status, "failed");
        assert!(task.notified);
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            0,
            "foregrounded completion must not enqueue the XML notification"
        );

        // Unknown / non-local_agent ids are rejected (CC :277-280).
        assert!(foreground_main_session_task("missing", &store).is_none());

        for id in [&first.task_id, &second.task_id] {
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
        crate::utils::message_queue_manager::clear_command_queue();
    }

    /// CC `:116-122`: the main-session task's process-exit cleanup removes
    /// its entry (it does not kill it), and `completeMainSessionTask`
    /// unregisters it (`:185`).
    #[test]
    fn shutdown_cleanup_removes_the_entry_and_completion_unregisters_it() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::message_queue_manager::clear_command_queue();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let store = store();

        let removed = register_main_session_task("removed at exit", &store, None, None);
        assert!(store.get().tasks.contains_key(&removed.task_id));
        crate::utils::cleanup_registry::run_cleanup_functions_sync();
        assert!(!store.get().tasks.contains_key(&removed.task_id));

        let completed = register_main_session_task("completed", &store, None, None);
        let registration = entry(&store, &completed.task_id)
            .unregister_cleanup
            .expect("registered with a cleanup");
        complete_main_session_task(&completed.task_id, true, &store);
        assert!(
            !registration.unregister(),
            "completeMainSessionTask unregistered it"
        );

        for id in [&removed.task_id, &completed.task_id] {
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
        crate::utils::message_queue_manager::clear_command_queue();
    }

    /// One completed content block, as `claude.rs` builds it: its own uuid,
    /// a message identity, no stop reason yet.
    fn block(content: crate::types::message::AssistantContent) -> crate::types::message::Message {
        crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                content,
                crate::types::message::AssistantContent::MessageIdentity(
                    crate::types::message::AssistantMessageIdentity::new(
                        Some("req_background".to_string()),
                        Some("msg_background".to_string()),
                    ),
                ),
            ],
            model: Some("claude-sonnet-4-6".to_string()),
            stop_reason: None,
            usage: None,
        })
    }

    /// The model: the first call answers with a text block and `tool_uses`
    /// calls of a tool the session does not have (input `{"index": i}`),
    /// every later call with one text block. With `hold`, the answer to that
    /// call (by index) waits until the test lets it out. With `fail`, the
    /// call panics: the query's thread dies without returning, as an error no
    /// catch in CC's `query()` takes would leave it. (A thrown model error is
    /// not that: `query()` catches it, yields an error message and returns.)
    #[derive(Clone)]
    struct BackgroundSessionDeps {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        hold: Option<(usize, async_channel::Receiver<()>)>,
        tool_uses: usize,
        fail: bool,
    }

    impl BackgroundSessionDeps {
        fn new(hold: Option<(usize, async_channel::Receiver<()>)>) -> Self {
            Self {
                calls: Arc::default(),
                hold,
                tool_uses: 1,
                fail: false,
            }
        }
    }

    fn missing_tool_activity(index: usize) -> local_agent_task::ToolActivity {
        local_agent_task::ToolActivity {
            tool_name: "NoSuchTool".to_string(),
            input: serde_json::json!({"index": index}),
            activity_description: None,
            is_search: false,
            is_read: false,
        }
    }

    impl crate::query::deps::QueryDeps for BackgroundSessionDeps {
        fn call_model(
            &self,
            _request: crate::query::deps::CallModelRequest,
        ) -> crate::query::deps::CallModelStreamFuture {
            use crate::services::api::claude::QueryModelStreamItem;
            use crate::types::message::{AssistantContent, Message, StopReason, ToolUseBlock};
            let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let first = call == 0;
            let hold = self
                .hold
                .clone()
                .filter(|(held_call, _)| *held_call == call);
            let tool_uses = self.tool_uses;
            let fail = self.fail;
            Box::pin(async move {
                if let Some((_, release)) = hold {
                    let _ = release.recv().await;
                }
                if fail {
                    panic!("the query dies");
                }
                let (tx, rx) = tokio::sync::mpsc::channel(16);
                let (blocks, stop_reason) = if first {
                    let mut blocks = vec![block(AssistantContent::Text(
                        "hello world".to_string().into(),
                    ))];
                    blocks.extend((0..tool_uses).map(|index| {
                        block(AssistantContent::ToolUse(ToolUseBlock {
                            id: crate::types::ids::ToolUseId(format!("toolu_background_{index}")),
                            name: "NoSuchTool".to_string(),
                            input: missing_tool_activity(index).input,
                        }))
                    }));
                    (blocks, StopReason::ToolUse)
                } else {
                    (
                        vec![block(AssistantContent::Text("done".to_string().into()))],
                        StopReason::EndTurn,
                    )
                };
                for message in blocks {
                    let Message::Assistant(assistant) = message else {
                        unreachable!()
                    };
                    tx.send(QueryModelStreamItem::Assistant(assistant))
                        .await
                        .ok();
                }
                tx.send(QueryModelStreamItem::AssistantDelta {
                    stop_reason: Some(stop_reason),
                    usage: None,
                })
                .await
                .ok();
                Ok(rx)
            })
        }
    }

    fn background_query_params() -> crate::query::QueryParams {
        crate::query::QueryParams {
            turn_id: "background-turn".to_string(),
            input: String::new(),
            messages: Vec::new(),
            model_messages: Vec::new(),
            system_prompt: Vec::new(),
            user_context: std::collections::BTreeMap::new(),
            system_context: std::collections::BTreeMap::new(),
            query_source: crate::constants::query_source::QuerySource::Prompt,
            token_budget: None,
            task_budget: None,
            max_turns: None,
            fallback_model: None,
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context: crate::tool::ToolUseContext::default(),
        }
    }

    /// The task once `done` holds, waiting on the store's own notifications.
    fn wait_for_task(
        store: &AppStore,
        task_id: &str,
        done: impl Fn(&LocalAgentTaskState) -> bool,
    ) -> LocalAgentTaskState {
        let (changed, changes) = async_channel::unbounded::<()>();
        let subscription = store.subscribe(Arc::new(move || {
            let _ = changed.try_send(());
        }));
        let task = futures::executor::block_on(async {
            loop {
                if let Some(task) = local_agent_task::get_local_agent_task(task_id, store) {
                    if done(&task) {
                        return task;
                    }
                }
                eprintln!("background session: waiting for task {task_id} to change");
                changes.recv().await.unwrap();
            }
        });
        subscription.unsubscribe();
        task
    }

    /// Waits for the session's task on the process runtime to end, then
    /// returns the task as it left it.
    fn finished(
        store: &AppStore,
        task_id: &str,
        session: Option<tokio::task::JoinHandle<()>>,
    ) -> LocalAgentTaskState {
        eprintln!("background session: waiting for session {task_id} to end");
        futures::executor::block_on(session.expect("the session runs")).unwrap();
        entry(store, task_id)
    }

    /// CC `startBackgroundSession` (`LocalMainSessionTask.ts:338-479`): the
    /// session's query runs on the task. While it runs, the task holds the
    /// session's user, assistant and system messages after the ones it
    /// started with, the text's estimated tokens, the tool use and its
    /// activity as `{toolName, input}`. Then it completes, keeping its last
    /// message (`completeMainSessionTask`, `:191`) with `message_delta`'s
    /// stop reason written onto it.
    #[test]
    fn a_background_session_runs_its_query_on_the_task_like_official() {
        use crate::types::message::{AssistantContent, Message, StopReason, UserContent};
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        let store = store();
        let initial = Message::User(crate::utils::messages::create_user_message(
            "investigate".to_string(),
        ));
        let (release, held) = async_channel::bounded(1);
        let rough = crate::services::token_estimation::rough_token_count_estimation;
        let text_of = |message: &Message| match message {
            Message::Assistant(assistant) => {
                assistant.content.iter().find_map(|content| match content {
                    AssistantContent::Text(text) => Some(text.text.clone()),
                    _ => None,
                })
            }
            _ => None,
        };

        let (task_id, session) = start_background_session_with_deps(
            vec![initial.clone()],
            background_query_params(),
            "investigate",
            &store,
            None,
            BackgroundSessionDeps::new(Some((1, held))),
        );
        // The model's second answer is held: the tool has answered.
        let running = wait_for_task(&store, &task_id, |task| {
            task.messages.iter().any(|message| {
                matches!(message, Message::User(user)
                    if user.content.iter().any(|content| matches!(content, UserContent::ToolResult(_))))
            })
        });
        assert_eq!(running.status, "running");
        assert!(is_main_session_task(&running));
        assert_eq!(running.messages[0], initial);
        assert!(running.messages.iter().all(|message| matches!(
            message,
            Message::User(_) | Message::Assistant(_) | Message::System(_)
        )));
        assert_eq!(
            running
                .messages
                .iter()
                .filter_map(text_of)
                .collect::<Vec<_>>(),
            ["hello world"]
        );
        let progress = running.progress.expect("the session's progress");
        assert_eq!(progress.token_count, rough("hello world") as u64);
        assert_eq!(progress.tool_use_count, 1);
        assert_eq!(progress.recent_activities, [missing_tool_activity(0)]);

        release.try_send(()).unwrap();
        let task = finished(&store, &task_id, session);
        assert_eq!(task.status, "completed");
        let [last] = task.messages.as_slice() else {
            panic!("completion keeps the last message: {:#?}", task.messages);
        };
        assert_eq!(text_of(last).as_deref(), Some("done"));
        let Message::Assistant(last) = last else {
            unreachable!()
        };
        assert_eq!(last.stop_reason, Some(StopReason::EndTurn));
        let progress = task.progress.expect("the session's progress");
        assert_eq!(
            progress.token_count,
            (rough("hello world") + rough("done")) as u64
        );
        assert_eq!(progress.tool_use_count, 1);

        crate::utils::message_queue_manager::clear_command_queue();
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `:357-363`, `:409-418`: the session's transcript is the task's own
    /// file — the conversation it started with first, then each message as it
    /// comes, chained to the one before, the last assistant with its
    /// `message_delta` values.
    #[test]
    fn a_background_session_writes_its_own_transcript_like_official() {
        use crate::utils::session_storage::{
            clear_agent_transcript_subdir, flush_session_storage, get_agent_transcript_path,
            is_session_write_enabled, reset_session_file_pointer, set_test_projects_dir_override,
        };
        use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        assert!(is_session_write_enabled());
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        let root = std::env::temp_dir().join(format!(
            "cometix-background-session-{}",
            uuid::Uuid::new_v4()
        ));
        let _projects = set_test_projects_dir_override(root.join("projects"));
        let cwd = root.join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let _project = PinnedProjectDir::at(&cwd);
        crate::bootstrap::state::switch_session("session-background", None);
        crate::utils::session_storage::clear_session_metadata();
        reset_session_file_pointer();

        let store = store();
        let initial = crate::types::message::Message::User(
            crate::utils::messages::create_user_message("investigate".to_string()),
        );
        let (task_id, session) = start_background_session_with_deps(
            vec![initial.clone()],
            background_query_params(),
            "investigate",
            &store,
            None,
            BackgroundSessionDeps::new(None),
        );
        finished(&store, &task_id, session);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(flush_session_storage())
            .unwrap();

        let rows: Vec<serde_json::Value> =
            std::fs::read_to_string(get_agent_transcript_path(&task_id))
                .expect("the session's transcript")
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(
            rows.iter()
                .map(|row| row["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["user", "assistant", "assistant", "user", "assistant"],
            "{rows:#?}"
        );
        assert_eq!(rows[0]["uuid"], initial.uuid());
        assert!(rows[0]["parentUuid"].is_null());
        for pair in rows.windows(2) {
            assert_eq!(pair[1]["parentUuid"], pair[0]["uuid"], "{rows:#?}");
        }
        assert_eq!(rows[1]["message"]["content"][0]["text"], "hello world");
        assert_eq!(rows[4]["message"]["content"][0]["text"], "done");
        assert_eq!(rows[4]["message"]["stop_reason"], "end_turn");

        crate::utils::message_queue_manager::clear_command_queue();
        clear_agent_transcript_subdir(&task_id);
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A session whose task is aborted before the model answers; `notified`
    /// is the task's flag at the abort. Returns the task as the session left
    /// it and the SDK's `task_notification` events.
    fn aborted_session(notified: bool) -> (String, LocalAgentTaskState, Vec<serde_json::Value>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        // The SDK event queue takes events in a non-interactive session.
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let store = store();
        let (release, held) = async_channel::bounded(1);

        let (task_id, session) = start_background_session_with_deps(
            vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("investigate".to_string()),
            )],
            background_query_params(),
            "investigate",
            &store,
            None,
            BackgroundSessionDeps::new(Some((0, held))),
        );
        local_agent_task::update_task_state(&task_id, &store, |task| {
            Some(LocalAgentTaskState {
                notified,
                ..task.clone()
            })
        });
        entry(&store, &task_id).abort_controller.abort();
        release.try_send(()).unwrap();
        let task = finished(&store, &task_id, session);
        let events = crate::utils::sdk_event_queue::drain_sdk_events()
            .into_iter()
            .filter(|event| event["subtype"] == "task_notification")
            .collect();
        (task_id, task, events)
    }

    /// CC `:387-401`: a session whose task is aborted leaves its loop at the
    /// next yield — marked notified, a `stopped` SDK event emitted, and no
    /// completion.
    #[test]
    fn an_aborted_background_session_stops_without_completing_like_official() {
        let _env_lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        let (task_id, task, stopped) = aborted_session(false);

        assert!(task.notified);
        assert_eq!(task.status, "running", "the completion is not reached");
        assert_eq!(stopped.len(), 1, "{stopped:#?}");
        assert_eq!(stopped[0]["task_id"], task_id.as_str());
        assert_eq!(stopped[0]["status"], "stopped");
        assert_eq!(stopped[0]["summary"], "investigate");
        assert_eq!(
            crate::utils::message_queue_manager::get_command_queue_length(),
            0,
            "no completion notification"
        );
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `:390-398`: a task the `chat:killAgents` path already marked
    /// notified (and emitted for) gets no second `stopped` event.
    #[test]
    fn an_aborted_background_session_already_notified_emits_nothing_like_official() {
        let _env_lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        let (task_id, task, stopped) = aborted_session(true);

        assert!(task.notified);
        assert_eq!(task.status, "running");
        assert!(stopped.is_empty(), "{stopped:#?}");
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `:403-409`: only user, assistant and system messages join the
    /// session. With one turn, the last thing the query yields is its
    /// `max_turns_reached` attachment, after the tool's result; completion
    /// keeps the last message the session took (`:191`), the tool's result.
    #[test]
    fn a_background_session_takes_no_attachment_like_official() {
        use crate::types::message::{Message, UserContent};
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        let store = store();
        let mut query_params = background_query_params();
        query_params.max_turns = Some(1);

        let (task_id, session) = start_background_session_with_deps(
            vec![Message::User(crate::utils::messages::create_user_message(
                "investigate".to_string(),
            ))],
            query_params,
            "investigate",
            &store,
            None,
            BackgroundSessionDeps::new(None),
        );
        let task = finished(&store, &task_id, session);

        assert_eq!(task.status, "completed");
        let [Message::User(last)] = task.messages.as_slice() else {
            panic!(
                "the tool's result is the last message: {:#?}",
                task.messages
            );
        };
        assert!(
            last.content
                .iter()
                .any(|content| matches!(content, UserContent::ToolResult(_))),
            "{last:#?}"
        );
        crate::utils::message_queue_manager::clear_command_queue();
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `:472-475`: a query that throws past its own catches fails the
    /// task. The port's query either returns such an error as its terminal's
    /// exception or, here, dies without returning at all.
    #[test]
    fn a_background_session_whose_query_dies_fails_the_task_like_official() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        let store = store();
        let mut deps = BackgroundSessionDeps::new(None);
        deps.fail = true;

        let (task_id, session) = start_background_session_with_deps(
            vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("investigate".to_string()),
            )],
            background_query_params(),
            "investigate",
            &store,
            None,
            deps,
        );
        let task = finished(&store, &task_id, session);

        assert_eq!(task.status, "failed");
        crate::utils::message_queue_manager::clear_command_queue();
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }

    /// CC `:428-433`: every tool use counts, and the recent activities keep
    /// the last five.
    #[test]
    fn a_background_session_keeps_the_last_five_activities_like_official() {
        let _task_lock = TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::message_queue_manager::clear_command_queue();
        let store = store();
        let mut deps = BackgroundSessionDeps::new(None);
        deps.tool_uses = 6;

        let (task_id, session) = start_background_session_with_deps(
            vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("investigate".to_string()),
            )],
            background_query_params(),
            "investigate",
            &store,
            None,
            deps,
        );
        let task = finished(&store, &task_id, session);

        let progress = task.progress.expect("the session's progress");
        assert_eq!(progress.tool_use_count, 6);
        assert_eq!(
            progress.recent_activities,
            (1..6).map(missing_tool_activity).collect::<Vec<_>>()
        );
        crate::utils::message_queue_manager::clear_command_queue();
        let _ = crate::utils::task::disk_output::cleanup_task_output(&task_id);
    }
}
