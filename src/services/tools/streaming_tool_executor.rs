//! Streaming parallel tool executor.
//!
//! Maps to: CC `services/tools/StreamingToolExecutor.ts` — the
//! `StreamingToolExecutor` class (`addTool`, `getCompletedResults`,
//! `getRemainingResults`, `discard`) that starts eligible tools while the
//! assistant message is still streaming and drains remaining results afterwards.
//!
//! This Rust port keeps the official file boundary and data model. It runs
//! each tool's `runToolUse` chain on a worker thread and buffers
//! `MessageUpdate`s for the query loop. As in CC, an interactive permission
//! request is awaited inside the tool's own run (`canUseTool`), on the worker.

use crate::services::tools::tool_execution::{
    PreparedPreToolUseHooks, ToolContextModifier, find_tool_call,
    prepare_permission_request_before_prompt, run_tool_use,
    streamed_check_permissions_and_call_tool_after_pre_tool_hooks_with_response,
};
use crate::services::tools::tool_orchestration::MessageUpdate;
use crate::tool::{AbortController, InterruptBehavior, ToolUseContext};
use crate::types::message::{AssistantMessage, ToolUseBlock, UserMessage};
use crate::types::permissions::ToolUseConfirm;
use crate::types::tools::Tool;
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolStatus {
    Queued,
    Executing,
    PermissionBlocked,
    Completed,
    Yielded,
}

#[derive(Clone, Debug)]
struct TrackedTool {
    id: String,
    block: ToolUseBlock,
    assistant_message: AssistantMessage,
    status: ToolStatus,
    is_concurrency_safe: bool,
    results: Vec<MessageUpdate>,
    pending_progress: Vec<MessageUpdate>,
    context_modifiers: Vec<ToolContextModifier>,
    pre_tool_prevent_continuation: bool,
    pre_tool_stop_reason: Option<String>,
}

#[derive(Debug)]
struct ToolCompletion {
    id: String,
    results: Vec<MessageUpdate>,
    context_modifiers: Vec<ToolContextModifier>,
    bash_error_description: Option<String>,
    pre_tool_prevent_continuation: bool,
    pre_tool_stop_reason: Option<String>,
}

#[derive(Debug)]
enum ToolWorkerEvent {
    Completed(ToolCompletion),
    Progress {
        id: String,
        progress: crate::types::tools::ToolProgress,
    },
    /// The worker thread panicked before producing its completion. Rust-only:
    /// a CC tool that throws is caught inside `runToolUse`
    /// (`toolExecution.ts:469-489`) and still yields a result, so the
    /// executor turns this into that same error result instead of waiting
    /// on a completion that will never arrive (it holds a sender itself, so
    /// the channel never closes).
    Panicked {
        id: String,
        message: String,
    },
}

/// CC's reason for the sibling controller's abort
/// (`StreamingToolExecutor.ts:362` `abort('sibling_error')`), the one abort of
/// a tool's controller that does not pass up to the query's (`:301-318`).
const SIBLING_ERROR: &str = "sibling_error";

/// Maps to: CC `services/tools/StreamingToolExecutor.ts`
/// `class StreamingToolExecutor`.
pub struct StreamingToolExecutor {
    tool_definitions: Vec<Tool>,
    tools: Vec<TrackedTool>,
    tool_use_context: ToolUseContext,
    has_errored: bool,
    errored_tool_description: String,
    sibling_abort_controller: AbortController,
    /// Shared with each tool's abort listener, which reads it when the
    /// tool's controller aborts (`!this.discarded`, `:310`).
    discarded: std::sync::Arc<std::sync::atomic::AtomicBool>,
    completion_tx: mpsc::Sender<ToolWorkerEvent>,
    completion_rx: mpsc::Receiver<ToolWorkerEvent>,
    wakeup_tx: async_channel::Sender<()>,
    wakeup_rx: async_channel::Receiver<()>,
}

impl StreamingToolExecutor {
    /// Maps to: CC `StreamingToolExecutor.constructor(...)`.
    pub fn new(tool_definitions: Vec<Tool>, mut tool_use_context: ToolUseContext) -> Self {
        tool_use_context.tools = tool_definitions.clone();
        let (completion_tx, completion_rx) = mpsc::channel();
        let (wakeup_tx, wakeup_rx) = async_channel::unbounded();
        let sibling_abort_controller =
            AbortController::child_of(tool_use_context.abort_controller.clone());
        Self {
            tool_definitions,
            tools: Vec::new(),
            tool_use_context,
            has_errored: false,
            errored_tool_description: String::new(),
            sibling_abort_controller,
            discarded: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            completion_tx,
            completion_rx,
            wakeup_tx,
            wakeup_rx,
        }
    }

    /// Async wakeup used by the query actor to mirror CC promise resolution
    /// while the model stream is still open.
    pub fn wakeup_receiver(&self) -> async_channel::Receiver<()> {
        self.wakeup_rx.clone()
    }

    /// Maps to: CC `StreamingToolExecutor.discard()`.
    pub fn discard(&mut self) {
        self.discarded
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_discarded(&self) -> bool {
        self.discarded.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Stops the tools this executor started, through the controller they
    /// all descend from, leaving the turn's own controller alone. Port-only:
    /// when a model error ends the turn after synthetic error results for its
    /// streamed tool_uses (`yieldMissingToolResultBlocks`), the port stops
    /// those tools instead of letting them run unconsumed. CC's catch
    /// (`query.ts:955-996`) aborts nothing, so the turn does not read as
    /// aborted to the REPL (`REPL.tsx:4006-4009`, `:2901-2918`). The reason
    /// is the sibling error's for that: it is the abort a tool's listener does
    /// not pass up to the turn's controller.
    pub(crate) fn abort_started_tools(&self) {
        self.sibling_abort_controller
            .abort_with_reason(SIBLING_ERROR);
    }

    /// Add a tool to the execution queue.
    /// Maps to: CC `StreamingToolExecutor.addTool(block, assistantMessage)`.
    pub fn add_tool(&mut self, block: ToolUseBlock, assistant_message: AssistantMessage) {
        let Some(tool_definition) =
            crate::types::tools::find_tool_by_name(&self.tool_definitions, &block.name)
        else {
            self.tools.push(TrackedTool {
                id: block.id.0.clone(),
                results: vec![synthetic_error_update(
                    &block,
                    &assistant_message,
                    &self.tool_use_context,
                    format!(
                        "<tool_use_error>Error: No such tool available: {}</tool_use_error>",
                        block.name
                    ),
                )],
                block,
                assistant_message,
                status: ToolStatus::Completed,
                is_concurrency_safe: true,
                pending_progress: Vec::new(),
                context_modifiers: Vec::new(),
                pre_tool_prevent_continuation: false,
                pre_tool_stop_reason: None,
            });
            return;
        };

        // Maps to: CC `services/tools/StreamingToolExecutor.ts:104-112`.
        // `safeParse(...).data`, not the raw model JSON, owns the
        // concurrency decision for this streaming queue entry. An MCP tool's
        // `inputSchema` is MCPTool's `z.object({}).passthrough()`
        // (`MCPTool.ts:14`), which asks only for an object; its
        // `isConcurrencySafe()` is `annotations?.readOnlyHint ?? false`.
        let is_concurrency_safe = if tool_definition.is_mcp {
            block.input.is_object() && tool_definition.mcp_annotations.read_only_hint
        } else {
            let tool = find_tool_call(&tool_definition.name);
            let schema =
                crate::services::tools::tool_execution::tool_input_schema(&tool_definition);
            tool.zip(schema).is_some_and(|(tool, schema)| {
                let normalized = tool.normalize_input(&block.input);
                crate::utils::zod::safe_parse(schema, &normalized).is_ok_and(|parsed_input| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        tool.is_concurrency_safe(&parsed_input)
                    }))
                    .unwrap_or(false)
                })
            })
        };
        self.tools.push(TrackedTool {
            id: block.id.0.clone(),
            block,
            assistant_message,
            status: ToolStatus::Queued,
            is_concurrency_safe,
            results: Vec::new(),
            pending_progress: Vec::new(),
            context_modifiers: Vec::new(),
            pre_tool_prevent_continuation: false,
            pre_tool_stop_reason: None,
        });
        self.process_queue();
    }

    /// Maps to: CC `StreamingToolExecutor.getCompletedResults()`.
    pub fn get_completed_results(&mut self) -> Vec<MessageUpdate> {
        if self.is_discarded() {
            return Vec::new();
        }
        self.drain_completed_workers();

        let mut results = Vec::new();
        for tool in &mut self.tools {
            while !tool.pending_progress.is_empty() {
                results.push(tool.pending_progress.remove(0));
            }

            if tool.status == ToolStatus::Yielded {
                continue;
            }

            if tool.status == ToolStatus::PermissionBlocked {
                if !tool.results.is_empty() {
                    // Whole-snapshot adoption is only safe at a serial point
                    // (no concurrent sibling may have merged context changes
                    // in the meantime); concurrent-safe tools contribute via
                    // commutative modifiers applied in `apply_completion`.
                    let adopt_snapshot = !tool.is_concurrency_safe;
                    for mut update in std::mem::take(&mut tool.results) {
                        if adopt_snapshot {
                            let live = self.tool_use_context.clone();
                            self.tool_use_context = update.new_context.clone();
                            self.tool_use_context.retain_file_read_handles_from(&live);
                            // The snapshot holds the tool's own controller;
                            // CC's executor context keeps the query's.
                            self.tool_use_context.abort_controller = live.abort_controller;
                        }
                        // CC yields one live shared context. Never expose a
                        // concurrent worker's pre-merge clone to query.rs.
                        update.new_context = self.tool_use_context.clone();
                        results.push(update);
                    }
                    // The tool is still logically executing: CC's
                    // `runToolUse(...)` promise is awaiting the interactive
                    // permission decision inside `StreamingToolExecutor`.
                    break;
                }
                continue;
            }

            if tool.status == ToolStatus::Completed {
                tool.status = ToolStatus::Yielded;
                let adopt_snapshot = !tool.is_concurrency_safe;
                for mut update in tool.results.clone() {
                    if adopt_snapshot {
                        let live = self.tool_use_context.clone();
                        self.tool_use_context = update.new_context.clone();
                        self.tool_use_context.retain_file_read_handles_from(&live);
                        // As above: the query's controller, not the tool's
                        // (`execute_tool` reads it as `query_abort`).
                        self.tool_use_context.abort_controller = live.abort_controller;
                    }
                    update.new_context = self.tool_use_context.clone();
                    results.push(update);
                }
                mark_tool_use_as_complete(&mut self.tool_use_context, &tool.id);
            } else if tool.status == ToolStatus::Executing && !tool.is_concurrency_safe {
                break;
            }
        }
        results
    }

    /// Drain every remaining buffered result.
    /// Maps to: CC `StreamingToolExecutor.getRemainingResults()`.
    pub fn get_remaining_results(&mut self) -> Vec<MessageUpdate> {
        if self.is_discarded() {
            return Vec::new();
        }

        let mut results = Vec::new();
        while self.has_unfinished_tools() {
            self.process_queue();
            let completed = self.get_completed_results();
            if !completed.is_empty() {
                let blocked_on_permission =
                    completed.iter().any(|update| update.blocked_on_permission);
                results.extend(completed);
                if blocked_on_permission {
                    return results;
                }
                continue;
            }

            if self.has_executing_tools() {
                if !self.recv_one_completed_worker() {
                    break;
                }
                continue;
            }

            // Queued tools with no executing worker should have been started by
            // `process_queue()`. Avoid an infinite loop if a future gating bug
            // leaves a queue item behind — but make that bug loud in debug
            // builds instead of silently dropping the tool.
            debug_assert!(
                !self
                    .tools
                    .iter()
                    .any(|tool| tool.status == ToolStatus::Queued),
                "StreamingToolExecutor: queued tool left behind with no executing worker"
            );
            break;
        }
        results.extend(self.get_completed_results());
        results
    }

    /// Maps to: CC `StreamingToolExecutor.getUpdatedContext()`.
    pub fn get_updated_context(&self) -> ToolUseContext {
        self.tool_use_context.clone()
    }

    /// Rust actor-resume seam: after an interactive permission continuation
    /// updates the authoritative `ToolUseContext`, sync it back before queued
    /// streaming tools start. CC keeps this object live by reference; Rust's
    /// query actor owns cloned state across pause/resume yields.
    pub fn sync_tool_use_context(&mut self, mut tool_use_context: ToolUseContext) {
        tool_use_context.retain_file_read_handles_from(&self.tool_use_context);
        tool_use_context.tools = self.tool_definitions.clone();
        self.tool_use_context = tool_use_context;
    }

    /// Maps to: CC `services/tools/StreamingToolExecutor.ts#StreamingToolExecutor.canExecuteTool`.
    fn can_execute_tool(&self, is_concurrency_safe: bool) -> bool {
        let executing = self
            .tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.status,
                    ToolStatus::Executing | ToolStatus::PermissionBlocked
                )
            })
            .collect::<Vec<_>>();
        executing.is_empty()
            || (is_concurrency_safe && executing.iter().all(|tool| tool.is_concurrency_safe))
    }

    /// Maps to: CC `StreamingToolExecutor.processQueue()`.
    fn process_queue(&mut self) {
        self.drain_completed_workers();
        let mut index = 0;
        while index < self.tools.len() {
            if self.tools[index].status != ToolStatus::Queued {
                index += 1;
                continue;
            }
            let is_concurrency_safe = self.tools[index].is_concurrency_safe;
            if self.can_execute_tool(is_concurrency_safe) {
                self.execute_tool(index);
                index += 1;
            } else {
                if !is_concurrency_safe {
                    break;
                }
                index += 1;
            }
        }
    }

    /// Maps to: CC `StreamingToolExecutor.executeTool(...)`.
    fn execute_tool(&mut self, index: usize) {
        if self.is_discarded() {
            return;
        }

        let block = self.tools[index].block.clone();
        let assistant_message = self.tools[index].assistant_message.clone();
        let id = self.tools[index].id.clone();
        let query_abort = self.tool_use_context.abort_controller.clone();
        let mut context = self.tool_use_context.clone();
        context.abort_controller = AbortController::child_of(self.sibling_abort_controller.clone());
        context.mark_in_progress(id.clone());
        self.tool_use_context.mark_in_progress(id.clone());
        self.tools[index].status = ToolStatus::Executing;
        self.update_interruptible_state();

        // CC `executeTool`'s `initialAbortReason` (`:278-292`).
        if self.has_errored || abort_takes_update(&context.abort_controller, &block.name) {
            let reason = if self.has_errored {
                if self.errored_tool_description.is_empty() {
                    "Cancelled: parallel tool call errored".to_string()
                } else {
                    format!(
                        "Cancelled: parallel tool call {} errored",
                        self.errored_tool_description
                    )
                }
            } else {
                "User rejected tool use".to_string()
            };
            self.apply_completion(ToolCompletion {
                id,
                results: vec![synthetic_error_update(
                    &block,
                    &assistant_message,
                    &context,
                    reason,
                )],
                context_modifiers: vec![ToolContextModifier::mark_complete(block.id.0.clone())],
                bash_error_description: None,
                pre_tool_prevent_continuation: false,
                pre_tool_stop_reason: None,
            });
            return;
        }

        // CC `:301-318`: the tool's controller aborting for any reason but a
        // sibling error — a declined permission dialog's `cancelAndAbort`
        // (`PermissionContext.ts`) — aborts the query's controller with that
        // reason, so the query's post-tool abort check ends the turn and the
        // siblings take `user_interrupted`. The worker holds the listener;
        // it is removed when the tool's run ends. A sibling abort already
        // under way counts as the reason too: in CC it reaches the tool's
        // controller synchronously, so a later `abort()` there is a no-op.
        // Here such an abort returns at once once the sibling flag is set
        // (`AbortController::abort_with_reason`), but one that passed its own
        // check just before the flag was set still runs this listener.
        let pass_up = {
            let query_abort = query_abort.clone();
            let sibling = self.sibling_abort_controller.clone();
            let discarded = std::sync::Arc::clone(&self.discarded);
            context.abort_controller.add_abort_listener(move |reason| {
                if reason != SIBLING_ERROR
                    && !sibling.is_aborted()
                    && !query_abort.is_aborted()
                    && !discarded.load(std::sync::atomic::Ordering::SeqCst)
                {
                    query_abort.abort_with_reason(reason);
                }
            })
        };
        let worker_tx = self.completion_tx.clone();
        let worker_wakeup_tx = self.wakeup_tx.clone();
        let progress_tx = self.completion_tx.clone();
        let progress_wakeup_tx = self.wakeup_tx.clone();
        let progress_tool_id = id.clone();
        // Route progress exclusively through the executor's buffer so the
        // query actor emits it interleaved (and ordered) with message
        // updates via `getCompletedResults`, matching CC. Chaining the
        // context-level sink here would double-send every snapshot and let
        // the slower buffered copy overwrite a newer direct one.
        context.tool_progress_sink = crate::tool::ToolProgressSink(Some(std::sync::Arc::new(
            move |progress: crate::types::tools::ToolProgress| {
                let _ = progress_tx.send(ToolWorkerEvent::Progress {
                    id: progress_tool_id.clone(),
                    progress,
                });
                let _ = progress_wakeup_tx.try_send(());
            },
        )));
        // See tool_orchestration.rs: CC's AsyncLocalStorage stores (teammate,
        // agent, cwd override) reach every tool continuation; Rust's
        // task-locals must be carried across the worker thread (PORTING A5).
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        std::thread::spawn(move || {
            let _pass_up = pass_up;
            let event = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let id = block.id.0.clone();
                    // A panic still produces an event (see
                    // `ToolWorkerEvent::Panicked`); the panic hook has already
                    // reported it on stderr by the time it is caught here.
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        async_context.sync_scope(|| {
                            // The worker is the tool use's whole chain, gate
                            // through call; see
                            // `cwd_override_missing_from_task_local`.
                            let missing = crate::services::tools::tool_execution::cwd_override_missing_from_task_local(
                                &context,
                                &block.name,
                            );
                            let worker =
                                Box::pin(execute_tool_worker(block, assistant_message, context, query_abort));
                            match missing {
                                Some(expected) => runtime.block_on(
                                    crate::utils::cwd::run_with_cwd_override(expected, worker),
                                ),
                                None => runtime.block_on(worker),
                            }
                        })
                    })) {
                        Ok(completion) => ToolWorkerEvent::Completed(completion),
                        Err(payload) => ToolWorkerEvent::Panicked {
                            id,
                            message: panic_payload_message(payload.as_ref()),
                        },
                    }
                }
                Err(error) => ToolWorkerEvent::Completed(ToolCompletion {
                    id: block.id.0.clone(),
                    results: vec![synthetic_error_update(
                        &block,
                        &assistant_message,
                        &context,
                        format!("<tool_use_error>runtime_error: {error}</tool_use_error>"),
                    )],
                    context_modifiers: vec![ToolContextModifier::mark_complete(block.id.0.clone())],
                    bash_error_description: None,
                    pre_tool_prevent_continuation: false,
                    pre_tool_stop_reason: None,
                }),
            };
            let _ = worker_tx.send(event);
            let _ = worker_wakeup_tx.try_send(());
        });
    }

    fn drain_completed_workers(&mut self) {
        while let Ok(event) = self.completion_rx.try_recv() {
            self.apply_worker_event(event);
        }
    }

    fn recv_one_completed_worker(&mut self) -> bool {
        match self.completion_rx.recv() {
            Ok(event) => {
                self.apply_worker_event(event);
                true
            }
            Err(_) => false,
        }
    }

    fn apply_worker_event(&mut self, event: ToolWorkerEvent) {
        match event {
            ToolWorkerEvent::Completed(completion) => self.apply_completion(completion),
            ToolWorkerEvent::Progress { id, progress } => {
                let update = progress_update(progress, &self.tool_use_context);
                if let Some(tool) = self.tools.iter_mut().find(|tool| tool.id == id) {
                    tool.pending_progress.push(update);
                }
            }
            ToolWorkerEvent::Panicked { id, message } => {
                let Some(tool) = self.tools.iter().find(|tool| tool.id == id) else {
                    return;
                };
                // Maps to CC `toolExecution.ts:469-489`, `runToolUse`'s catch:
                // `logError(error)`, then one `<tool_use_error>Error calling
                // tool (<name>): <message></tool_use_error>` result whose
                // `toolUseResult` is the bare detail and whose source is the
                // assistant message. Like any error result, a Bash one aborts
                // its siblings (`StreamingToolExecutor.ts:353-363`).
                let detailed_error = format!("Error calling tool ({}): {message}", tool.block.name);
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    detailed_error.clone(),
                ));
                // Like every update, the thrown one is taken first by
                // `getAbortReason`'s `user_interrupted` (`execute_tool_worker`).
                let interrupted =
                    abort_takes_update(&self.tool_use_context.abort_controller, &tool.block.name);
                let update = synthetic_error_update(
                    &tool.block,
                    &tool.assistant_message,
                    &self.tool_use_context,
                    if interrupted {
                        "User rejected tool use".to_string()
                    } else {
                        format!("<tool_use_error>{detailed_error}</tool_use_error>")
                    },
                );
                // Read after `getAbortReason` (`:335-345`), as every result
                // is; the sibling controller sees the query's abort and a
                // sibling error's alike.
                let bash_error_description =
                    (!abort_takes_update(&self.sibling_abort_controller, &tool.block.name)
                        && tool.block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME)
                        .then(|| StreamingToolExecutor::get_tool_description(&tool.block));
                self.apply_completion(ToolCompletion {
                    id: id.clone(),
                    results: vec![update],
                    context_modifiers: vec![ToolContextModifier::mark_complete(id)],
                    bash_error_description,
                    pre_tool_prevent_continuation: false,
                    pre_tool_stop_reason: None,
                });
            }
        }
    }

    fn apply_completion(&mut self, completion: ToolCompletion) {
        let sibling_error_already = self.has_errored;
        // CC reads `hasErrored` (`getAbortReason`, `:216-218`) before a
        // later update could name itself, so the first Bash error's
        // description stays.
        if let Some(description) = completion.bash_error_description.clone()
            && !sibling_error_already
        {
            self.has_errored = true;
            self.errored_tool_description = description;
            self.sibling_abort_controller
                .abort_with_reason(SIBLING_ERROR);
        }
        let Some(tool) = self.tools.iter_mut().find(|tool| tool.id == completion.id) else {
            return;
        };
        // Note on CC's per-tool `thisToolErrored` guard
        // (StreamingToolExecutor.ts:347-363): in this port a sibling killed
        // by the sibling-abort reports `interrupted` (an error result) too,
        // and — matching CC's abort path — must surface the synthetic
        // "Cancelled: parallel tool call …" message. A tool that genuinely
        // errored *before* the first sibling error is naturally preserved
        // because `sibling_error_already` is still false when its completion
        // is applied (completions are processed in arrival order).
        if sibling_error_already
            && matches!(
                tool.status,
                ToolStatus::Executing | ToolStatus::PermissionBlocked
            )
        {
            let reason = if self.errored_tool_description.is_empty() {
                "Cancelled: parallel tool call errored".to_string()
            } else {
                format!(
                    "Cancelled: parallel tool call {} errored",
                    self.errored_tool_description
                )
            };
            tool.results = vec![synthetic_error_update(
                &tool.block,
                &tool.assistant_message,
                &self.tool_use_context,
                reason,
            )];
            tool.context_modifiers = vec![ToolContextModifier::mark_complete(tool.id.clone())];
            tool.pre_tool_prevent_continuation = false;
            tool.pre_tool_stop_reason = None;
        } else {
            tool.results = completion.results;
            tool.context_modifiers = completion.context_modifiers;
            tool.pre_tool_prevent_continuation = completion.pre_tool_prevent_continuation;
            tool.pre_tool_stop_reason = completion.pre_tool_stop_reason;
        }
        tool.status = if tool
            .results
            .iter()
            .any(|update| update.blocked_on_permission)
        {
            ToolStatus::PermissionBlocked
        } else {
            ToolStatus::Completed
        };
        // Apply modifiers unconditionally. Each is safe to apply out of order
        // and more than once: mark-complete is idempotent, and a skill's
        // `getAppState` wrapper projects the same union and effort however
        // many times it is layered (a non-concurrent tool's own context
        // replaces this one when its results are yielded anyway). So
        // concurrent siblings may complete in any order — unlike taking a
        // worker's whole snapshot context, which would drop what other
        // siblings changed in the meantime.
        for modifier in &tool.context_modifiers {
            self.tool_use_context = modifier.modify_context(self.tool_use_context.clone());
        }
        self.update_interruptible_state();
    }

    /// Maps to: CC `StreamingToolExecutor.updateInterruptibleState()`
    /// (`StreamingToolExecutor.ts:254-260`): whether every executing tool may
    /// be cancelled by a new prompt, read off the executor's own tools as one
    /// starts (`:270`) and as one completes (`:290`, `:386`). A worker never
    /// writes it: its context is a copy from its start.
    ///
    /// Seam: a discarded executor reads no more completions, so its last value
    /// stays until the executor that replaces it starts a tool or the turn
    /// ends, where the REPL clears the flag; CC's discarded tools keep
    /// updating it as they finish. No tool cancels in this version, so the
    /// flag is always false.
    fn update_interruptible_state(&self) {
        let mut executing = self
            .tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.status,
                    ToolStatus::Executing | ToolStatus::PermissionBlocked
                )
            })
            .peekable();
        let interruptible = executing.peek().is_some()
            && executing
                .all(|tool| tool_interrupt_behavior(&tool.block.name) == InterruptBehavior::Cancel);
        if let Some(set) = self
            .tool_use_context
            .set_has_interruptible_tool_in_progress
            .0
            .as_ref()
        {
            set(interruptible);
        }
    }

    /// Maps to: CC `services/tools/StreamingToolExecutor.ts#StreamingToolExecutor.hasExecutingTools`.
    fn has_executing_tools(&self) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.status == ToolStatus::Executing)
    }

    /// Maps to: CC `services/tools/StreamingToolExecutor.ts#StreamingToolExecutor.hasUnfinishedTools`.
    fn has_unfinished_tools(&self) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.status != ToolStatus::Yielded)
    }

    /// Maps to: CC `services/tools/StreamingToolExecutor.ts#StreamingToolExecutor.getToolDescription`.
    fn get_tool_description(block: &ToolUseBlock) -> String {
        let summary = block
            .input
            .get("command")
            .or_else(|| block.input.get("file_path"))
            .or_else(|| block.input.get("pattern"))
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if summary.is_empty() {
            return block.name.clone();
        }
        let truncated = if summary.encode_utf16().count() > 40 {
            format!(
                "{}…",
                String::from_utf16_lossy(&summary.encode_utf16().take(40).collect::<Vec<_>>())
            )
        } else {
            summary.to_string()
        };
        format!("{}({truncated})", block.name)
    }
}

/// `query_abort` is the query's own controller (`toolUseContext.abortController`),
/// which an interrupt aborts — not the per-tool child the sibling-error
/// cascade also aborts.
///
/// Maps to: CC `executeTool`'s `collectResults` loop
/// (`StreamingToolExecutor.ts:333-346`) over the tool's `runToolUse`
/// updates. Apart from progress, which the worker sends as it comes,
/// `runToolUse` yields them together once `checkPermissionsAndCallTool`
/// resolves (`toolExecution.ts:558-568`), and the loop reads
/// `getAbortReason` before the first: when the user interrupted the tool,
/// `createSyntheticErrorMessage('user_interrupted')` (`:158-173`) answers it
/// and the loop breaks, so the batch — hook messages, the result,
/// PostToolUse feedback, `newMessages`, their context modifiers — is
/// dropped. The sibling error that `getAbortReason` checks first is the
/// executor's (`apply_completion`), the streaming fallback's needs nothing
/// (a discarded executor yields no results). Seam: CC also reads it before
/// each progress update, so a tool interrupted mid-run completes at its next
/// progress — leaving the in-progress set and yielding no further progress —
/// without waiting for its run to end; here the worker's run ends first, and
/// its progress keeps coming through `pending_progress` until then.
async fn execute_tool_worker(
    block: ToolUseBlock,
    assistant_message: AssistantMessage,
    context: ToolUseContext,
    query_abort: AbortController,
) -> ToolCompletion {
    let context_at_start = context.clone();
    let completion = run_tool_use_in_worker(
        block.clone(),
        assistant_message.clone(),
        context,
        query_abort.clone(),
    )
    .await;
    if !abort_takes_update(&query_abort, &block.name) {
        return completion;
    }
    let id = completion.id;
    let modifier = ToolContextModifier::mark_complete(id.clone());
    ToolCompletion {
        results: vec![synthetic_error_update(
            &block,
            &assistant_message,
            &modifier.modify_context(context_at_start),
            "User rejected tool use".to_string(),
        )],
        context_modifiers: vec![modifier],
        id,
        bash_error_description: None,
        pre_tool_prevent_continuation: false,
        pre_tool_stop_reason: None,
    }
}

/// The tool use's `runToolUse` chain in the worker: the gate, the PreToolUse
/// hooks, the permission decision and the call.
async fn run_tool_use_in_worker(
    block: ToolUseBlock,
    assistant_message: AssistantMessage,
    mut context: ToolUseContext,
    query_abort: AbortController,
) -> ToolCompletion {
    let id = block.id.0.clone();
    let mut results = Vec::new();
    let mut context_modifiers = Vec::new();
    let mut permission_queue = Vec::<ToolUseConfirm>::new();
    let gate = run_tool_use(&block, &assistant_message, &context, &mut permission_queue);

    let Some(request) = gate.request else {
        // `run_tool_use`'s own cancel result (`toolExecution.ts:415-451`) is
        // one an abort produced, which `getAbortReason` takes first.
        let aborted = abort_takes_update(&context.abort_controller, &block.name);
        let modifier = ToolContextModifier::mark_complete(id.clone());
        context = modifier.modify_context(context);
        context_modifiers.push(modifier.clone());
        let update = MessageUpdate {
            message: gate.message,
            model_message: None,
            new_message: None,
            progress: None,
            tool_result: gate.tool_result,
            new_context: context,
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: gate.forced_choice,
            context_modifier: Some(modifier),
        };
        let bash_error_description = (!aborted
            && block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
            && is_error_tool_result(update.tool_result.as_ref()))
        .then(|| StreamingToolExecutor::get_tool_description(&block));
        results.push(update);
        return ToolCompletion {
            id,
            results,
            context_modifiers,
            bash_error_description,
            pre_tool_prevent_continuation: false,
            pre_tool_stop_reason: None,
        };
    };

    let pre_tool_prepare = prepare_permission_request_before_prompt(&request, &context).await;
    let pre_tool_prevent_continuation = pre_tool_prepare.prevent_continuation;
    let pre_tool_stop_reason = pre_tool_prepare.stop_reason.clone();
    // The hooks' messages are the call's first `resultingMessages`, which
    // reach `runToolUse`'s stream with its result (`toolExecution.ts:
    // 557-561`): held here until the call ends. An abort that takes the
    // update meanwhile leaves only the synthetic error
    // (`StreamingToolExecutor.ts:332-345`), and a `canUseTool` that throws
    // errors the stream (`toolExecution.ts:562-564`): both drop them.
    let pre_tool_hook_messages = pre_tool_prepare.hook_messages;
    let pre_tool_hook_model_messages = pre_tool_prepare.hook_model_messages;
    // CC `toolExecution.ts:848-860`: a PreToolUse stop answers the tool use
    // before any permission check, after the hooks' messages. The `is_error`
    // result of a batch that threw counts for the Bash sibling cascade like
    // any other (`StreamingToolExecutor.ts:347-364`). One an abort caused
    // never gets there: `getAbortReason` (`:335-345`) takes an aborted
    // tool's update first (`abort_takes_update`, `execute_tool_worker`).
    if pre_tool_prepare.stop_execution {
        for hook_message in pre_tool_hook_messages {
            results.push(MessageUpdate {
                message: Some(hook_message),
                model_message: None,
                new_message: None,
                progress: None,
                tool_result: None,
                new_context: context.clone(),
                permission_request: None,
                blocked_on_permission: false,
                forced_choice: None,
                context_modifier: None,
            });
        }
        for model_message in pre_tool_hook_model_messages {
            results.push(MessageUpdate {
                message: None,
                model_message: Some(model_message),
                new_message: None,
                progress: None,
                tool_result: None,
                new_context: context.clone(),
                permission_request: None,
                blocked_on_permission: false,
                forced_choice: None,
                context_modifier: None,
            });
        }
        let aborted = abort_takes_update(&context.abort_controller, &block.name);
        let (message, tool_result) =
            crate::services::tools::tool_execution::pre_tool_use_stop_result(
                &id,
                &block.name,
                pre_tool_prepare.stop_reason.as_deref(),
                Some(&assistant_message),
            );
        let modifier = ToolContextModifier::mark_complete(id.clone());
        context = modifier.modify_context(context);
        context_modifiers.push(modifier.clone());
        let update = MessageUpdate {
            message: Some(message),
            model_message: None,
            new_message: None,
            progress: None,
            tool_result,
            new_context: context,
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: Some(modifier),
        };
        let bash_error_description = (!aborted
            && block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
            && is_error_tool_result(update.tool_result.as_ref()))
        .then(|| StreamingToolExecutor::get_tool_description(&block));
        results.push(update);
        return ToolCompletion {
            id,
            results,
            context_modifiers,
            bash_error_description,
            pre_tool_prevent_continuation: false,
            pre_tool_stop_reason: None,
        };
    }
    let mut request = pre_tool_prepare.request;
    let hook_choice = crate::services::tools::tool_execution::merge_forced_permission_choices(
        pre_tool_prepare.forced_choice,
        gate.forced_choice,
    );
    // A query abort whose reason takes the update (`getAbortReason`,
    // `abort_takes_update`) ends this wait: dropping the ask withdraws the
    // REPL row, cancels the SDK request, and the engine's wrapper records the
    // deny CC's `catch` would have returned
    // (`query_engine.rs#wrapped_can_use_tool`); `execute_tool_worker` then
    // answers the tool with the rejection. (The serial path ends its wait on
    // `QueryCommand::Abort` instead, `query.rs#wait_for_permission_decision`;
    // each matches CC's own path.) A resolution already in wins. An
    // `'interrupt'` of a blocking tool takes nothing (`getAbortReason`), so
    // the ask goes on as CC's does. In print that is the `'now'` command's
    // (`print.ts:1858-1863`): the SDK request, cancelled by its own abort
    // listener (`structured_io.rs`), settles as the `Tool permission request
    // failed` deny the tool keeps. The REPL's dialog keeps waiting, as CC's
    // does: its own `'now'` interrupt (`REPL.tsx:5444-5450`) has no producer,
    // and it interrupts on submit only when every running tool cancels
    // (`handlePromptSubmit.ts:319-332`), which no tool on either side does.
    // The future is dropped at the end of this block, before `context` is
    // written below.
    let required = {
        let mut interrupted = query_abort.signal();
        let mut pending = std::pin::pin!(
            crate::services::tools::tool_execution::apply_required_can_use_tool_after_hooks(
                request,
                &context,
                Some(&assistant_message),
                hook_choice,
                pre_tool_prepare.hook_supplied_updated_input,
            )
        );
        let settled = tokio::select! {
            biased;
            required = pending.as_mut() => Some(required),
            _ = interrupted.aborted() => None,
        };
        match settled {
            Some(required) => Some(required),
            None if !abort_takes_update(&query_abort, &block.name) => Some(pending.await),
            None => None,
        }
    };
    let Some(required) = required else {
        let modifier = ToolContextModifier::mark_complete(id.clone());
        context_modifiers.push(modifier);
        return ToolCompletion {
            id,
            results,
            context_modifiers,
            bash_error_description: None,
            pre_tool_prevent_continuation,
            pre_tool_stop_reason,
        };
    };
    let required = match required {
        Ok(required) => required,
        Err(error) => {
            let failed = crate::services::tools::tool_execution::permission_check_error_result(
                &id,
                &block.name,
                Some(&assistant_message),
                &error,
            );
            // As for the stop result above: a result an abort takes stays
            // out of the Bash sibling cascade.
            let aborted = abort_takes_update(&context.abort_controller, &block.name);
            let modifier = ToolContextModifier::mark_complete(id.clone());
            context = modifier.modify_context(context);
            context_modifiers.push(modifier.clone());
            results.push(MessageUpdate {
                message: failed.message,
                model_message: None,
                new_message: None,
                progress: None,
                tool_result: failed.tool_result,
                new_context: context,
                permission_request: None,
                blocked_on_permission: false,
                forced_choice: None,
                context_modifier: Some(modifier),
            });
            return ToolCompletion {
                id,
                results,
                context_modifiers,
                bash_error_description: (!aborted
                    && block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME)
                    .then(|| StreamingToolExecutor::get_tool_description(&block)),
                pre_tool_prevent_continuation,
                pre_tool_stop_reason,
            };
        }
    };
    // CC `StreamingToolExecutor.ts:320-323` runs `runToolUse` with
    // `canUseTool` in the tool's own task: an `ask` is answered inside
    // `canUseTool`, so the worker waits here for the decision.
    request = required.request;
    let response = required.response;
    let choice = response.choice;
    let result = streamed_check_permissions_and_call_tool_after_pre_tool_hooks_with_response(
        &request,
        &response,
        PreparedPreToolUseHooks {
            messages: pre_tool_hook_messages,
            model_messages: pre_tool_hook_model_messages,
            prevent_continuation: pre_tool_prevent_continuation,
            stop_reason: pre_tool_stop_reason.as_deref(),
        },
        &context,
        Some(&assistant_message),
    )
    .await;
    context = result.new_context.clone();
    // Maps to: CC `StreamingToolExecutor.ts:379-381` —
    // `contextModifiers.push(update.contextModifier.modifyContext)` for the
    // tool's own `ToolResult.contextModifier`. The executor replays this list
    // onto `this.toolUseContext` at :391-395 once the tool completes, which is
    // how the effect reaches the tools started after this one. `context` above
    // already carries it: tool execution applied it to `new_context`.
    if let Some(modifier) = result.context_modifier {
        context_modifiers.push(modifier);
    }
    let modifier = ToolContextModifier::mark_complete(id.clone());
    context = modifier.modify_context(context);
    context_modifiers.push(modifier.clone());

    for hook_message in result.pre_tool_messages {
        results.push(MessageUpdate {
            message: Some(hook_message),
            model_message: None,
            new_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }
    for model_message in result.pre_tool_model_messages {
        results.push(MessageUpdate {
            message: None,
            model_message: Some(model_message),
            new_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }

    let update = MessageUpdate {
        message: result.message,
        model_message: None,
        new_message: None,
        progress: None,
        tool_result: result.tool_result,
        new_context: context.clone(),
        permission_request: None,
        blocked_on_permission: false,
        forced_choice: Some(choice),
        // The row keeps this port's mark-complete modifier. The tool's own
        // `ToolResult.contextModifier` (CC `toolExecution.ts:1465-1470`) is
        // already in `context_modifiers` above, which is the list
        // `apply_completion` replays onto the executor's context — CC's
        // `StreamingToolExecutor.ts:391-395`.
        context_modifier: Some(modifier),
    };
    // CC `StreamingToolExecutor.ts:335-364`: `getAbortReason` is read before
    // the result, so one an abort takes counts for no Bash sibling cascade.
    let aborted = abort_takes_update(&context.abort_controller, &block.name);
    let bash_error_description = (!aborted
        && block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
        && is_error_tool_result(update.tool_result.as_ref()))
    .then(|| StreamingToolExecutor::get_tool_description(&block));
    results.push(update);

    // Official yield order is primary tool_result, PostToolUse feedback, then
    // supplemental ToolResult.newMessages; an MCP tool's PostToolUse feedback
    // comes last, inside `continuation_messages`.
    for trailing_message in result.post_tool_messages {
        results.push(MessageUpdate {
            message: Some(trailing_message),
            model_message: None,
            new_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }
    for model_message in result.post_tool_model_messages {
        results.push(MessageUpdate {
            message: None,
            model_message: Some(model_message),
            new_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }

    for new_message in result.new_messages {
        results.push(MessageUpdate {
            message: None,
            model_message: None,
            new_message: Some(new_message),
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }
    for model_message in result.continuation_messages {
        results.push(MessageUpdate {
            message: None,
            model_message: Some(model_message),
            new_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }

    ToolCompletion {
        id,
        results,
        context_modifiers,
        bash_error_description,
        pre_tool_prevent_continuation: false,
        pre_tool_stop_reason: None,
    }
}

/// Maps to: CC `services/tools/StreamingToolExecutor.ts#markToolUseAsComplete`.
fn mark_tool_use_as_complete(tool_use_context: &mut ToolUseContext, tool_use_id: &str) {
    tool_use_context.mark_complete(tool_use_id);
}

fn progress_update(
    progress: crate::types::tools::ToolProgress,
    context: &ToolUseContext,
) -> MessageUpdate {
    MessageUpdate {
        message: None,
        model_message: None,
        new_message: None,
        progress: Some(progress),
        tool_result: None,
        new_context: context.clone(),
        permission_request: None,
        blocked_on_permission: false,
        forced_choice: None,
        context_modifier: None,
    }
}

/// Maps to: CC `services/tools/StreamingToolExecutor.ts:153-205`
/// `StreamingToolExecutor.createSyntheticErrorMessage`.
fn create_synthetic_error_message(
    block: &ToolUseBlock,
    reason: String,
) -> crate::types::message::RenderableMessage {
    let is_user_rejection = reason.starts_with("User rejected");
    let tool_use_result = if is_user_rejection {
        "User rejected tool use".to_string()
    } else {
        crate::utils::messages::extract_tag(&reason, "tool_use_error")
            .unwrap_or_else(|| reason.clone())
    };
    let content = if is_user_rejection {
        crate::utils::messages::with_memory_correction_hint(crate::utils::messages::REJECT_MESSAGE)
    } else if reason.starts_with("<tool_use_error>") {
        reason
    } else {
        format!("<tool_use_error>{reason}</tool_use_error>")
    };
    // CC's synthetic message is `createUserMessage` with a tool_result block,
    // `is_error: true` for rejection and error alike, and every branch records
    // its own string as `toolUseResult` regardless of tool
    // (`StreamingToolExecutor.ts:153-205`); reject renders from the sentinel
    // content, not a stored status.
    crate::types::message::RenderableMessage::user_tool_result(
        uuid::Uuid::new_v4().to_string(),
        block.id.0.clone(),
        content,
        true,
    )
    .with_tool_use_result(Some(serde_json::Value::String(tool_use_result)))
}

/// Rust worker transport for `create_synthetic_error_message`; it adds no
/// synthetic-result policy and only projects the same message into the typed
/// model/context update carried by the streaming executor.
fn synthetic_error_update(
    block: &ToolUseBlock,
    assistant_message: &AssistantMessage,
    context: &ToolUseContext,
    reason: String,
) -> MessageUpdate {
    let message = create_synthetic_error_message(block, reason);
    // The row no longer stores a tool name; the caller has the block in
    // hand, mirroring CC's per-tool model mapping call shape.
    let mut tool_result =
        crate::services::tools::tool_execution::transcript_tool_result_to_model_message(
            &message,
            &block.name,
        );
    // CC `StreamingToolExecutor.ts:171/186/203`: every synthetic tool_result
    // records `sourceToolAssistantUUID: assistantMessage.uuid`.
    if !assistant_message.uuid.is_empty() {
        if let Some(result) = tool_result.as_mut() {
            result.source_tool_assistant_uuid = Some(assistant_message.uuid.clone());
        }
    }
    MessageUpdate {
        message: Some(message),
        model_message: None,
        new_message: None,
        progress: None,
        tool_result,
        new_context: context.clone(),
        permission_request: None,
        blocked_on_permission: false,
        forced_choice: None,
        context_modifier: Some(ToolContextModifier::mark_complete(block.id.0.clone())),
    }
}

/// The text of a caught panic payload: `panic!` with a literal carries a
/// `&str`, with formatting a `String`. Rust-only, standing in for CC's
/// `error.message` on a thrown `Error`.
pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_else(|| "tool worker panicked".to_string())
}

/// Maps to: CC `getAbortReason` (`StreamingToolExecutor.ts:210-231`) as the
/// Bash sibling cascade reads it (`:335-364`): whether an abort takes a
/// tool's update before the update is read as an error. Any abort of the
/// tool's controller does — the user's, a sibling error's, a declined
/// dialog's — except the query's `'interrupt'` for a tool whose interrupt
/// behavior is `'block'` (every 2.1.88 tool), whose error still cascades.
/// Read on the query's controller, it is `getAbortReason`'s
/// `user_interrupted`, whose synthetic message [`execute_tool_worker`] puts
/// in place of the tool's updates.
fn abort_takes_update(controller: &AbortController, tool_name: &str) -> bool {
    controller.is_aborted()
        && !(controller.reason().as_deref() == Some("interrupt")
            && tool_interrupt_behavior(tool_name) == InterruptBehavior::Block)
}

/// Maps to: CC `StreamingToolExecutor.getToolInterruptBehavior`
/// (`StreamingToolExecutor.ts:233-241`): an unknown tool, an MCP one or one
/// without `interruptBehavior` is `'block'`.
fn tool_interrupt_behavior(tool_name: &str) -> InterruptBehavior {
    find_tool_call(tool_name)
        .map(|tool| tool.interrupt_behavior())
        .unwrap_or(InterruptBehavior::Block)
}

fn is_error_tool_result(user_message: Option<&UserMessage>) -> bool {
    user_message.is_some_and(|message| {
        message.content.iter().any(|content| match content {
            crate::types::message::UserContent::ToolResult(result) => result.is_error,
            _ => false,
        })
    })
}

#[cfg(test)]
pub(crate) mod streaming_hook_decision_tests {
    //! Real streaming-worker boundary for CC's resolving PermissionRequest deny.
    use super::*;
    use crate::services::hooks::{
        HookCallback, RegisteredHook, RegisteredHookMatcher, RegisteredHooks,
    };
    use crate::types::message::{AssistantContent, UserContent};
    use crate::types::permissions::{PermissionRuleSource, PermissionRuleValue};
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use serde_json::json;
    use std::sync::Arc;

    struct RegisteredHooksGuard(Option<RegisteredHooks>);

    impl Drop for RegisteredHooksGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::replace_registered_hooks(self.0.take().unwrap_or_default());
        }
    }

    /// Test-only fixture shared with the serial query actor regression. Both
    /// exercise the production settings writer in an isolated localSettings root.
    pub(crate) struct PermissionRequestFixture {
        pub(crate) root: std::path::PathBuf,
        pub(crate) target: std::path::PathBuf,
        _project: PinnedProjectDir,
        _config: EnvVarGuard,
        _writes: EnvVarGuard,
        _simple: EnvVarGuard,
        _managed: crate::services::hooks::test_support::ManagedSettingsGuard,
        _registered: RegisteredHooksGuard,
        /// The tool uses whose ask reached the REPL's dialog.
        pub(crate) dialog_rows: Arc<std::sync::Mutex<Vec<String>>>,
        /// The dialog queue as the REPL holds it: every updater applied.
        pub(crate) dialog_queue: Arc<std::sync::Mutex<Vec<ToolUseConfirm>>>,
        /// What the dialog answers a row with when it is pushed; `None`
        /// leaves it up for the hooks to settle.
        pub(crate) dialog_answer:
            Arc<std::sync::Mutex<Option<crate::types::permissions::PermissionPromptResponse>>>,
    }

    impl PermissionRequestFixture {
        pub(crate) fn new(writes: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("cc-pr-resolution-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("config")).unwrap();
            let root = root.canonicalize().unwrap();
            std::fs::create_dir_all(root.join("workspace")).unwrap();
            let project = PinnedProjectDir::at(root.join("workspace"));
            let target = root.join("workspace/authorized.txt");
            std::fs::write(&target, "PermissionRequest authorized exact content\n").unwrap();
            std::fs::write(
                root.join("workspace/original.txt"),
                "must not read original\n",
            )
            .unwrap();
            Self {
                _config: EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
                _writes: EnvVarGuard::set("COMETIX_WRITE_ENABLED", writes),
                _simple: EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
                _managed: crate::services::hooks::test_support::ManagedSettingsGuard::install(
                    Some(r#"{"allowManagedHooksOnly":true}"#),
                ),
                _registered: RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks()),
                dialog_rows: Arc::default(),
                dialog_queue: Arc::default(),
                dialog_answer: Arc::default(),
                root,
                target,
                _project: project,
            }
        }

        pub(crate) fn context(&self) -> ToolUseContext {
            let mut permissions = crate::tool::ToolPermissionContext::default();
            permissions.always_ask_rules.insert(
                PermissionRuleSource::Session,
                vec![PermissionRuleValue::new("Read", None)],
            );
            // The main thread's cwd is the pinned project dir (`_project`):
            // no agent override, so `get_cwd()` reads the global cwd state.
            let mut context = ToolUseContext::with_permission_context(permissions);
            context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
            // The REPL's `canUseTool`, whose ask pushes its dialog row and lets
            // the PermissionRequest hooks race it (`interactiveHandler.ts:92`,
            // `:409-428`). The queue applies every updater; a pushed row is
            // recorded and, when `dialog_answer` is set, answered at once.
            let dialog_rows = self.dialog_rows.clone();
            let dialog_queue = self.dialog_queue.clone();
            let dialog_answer = self.dialog_answer.clone();
            context.can_use_tool = crate::hooks::use_can_use_tool::use_can_use_tool(
                crate::utils::swarm::leader_permission_bridge::SetToolUseConfirmQueueFn::new(
                    move |updater| {
                        let mut queue = dialog_queue.lock().unwrap();
                        let before: Vec<String> = queue
                            .iter()
                            .map(|row| row.tool_use_id().to_string())
                            .collect();
                        *queue = updater(std::mem::take(&mut *queue));
                        for row in queue.iter() {
                            if before.iter().any(|id| id == row.tool_use_id()) {
                                continue;
                            }
                            dialog_rows
                                .lock()
                                .unwrap()
                                .push(row.tool_use_id().to_string());
                            if let Some(answer) = dialog_answer.lock().unwrap().clone() {
                                row.responder.respond(answer);
                            }
                        }
                    },
                ),
                // The REPL's setter, writing this context's store.
                crate::utils::swarm::leader_permission_bridge::SetToolPermissionContextFn::new({
                    let store = context.app_store.store_for_tasks().clone();
                    move |next, _| {
                        store.replace_with(|state| state.set_tool_permission_context(next))
                    }
                }),
            );
            context
        }

        pub(crate) fn block(&self) -> ToolUseBlock {
            ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_pr_resolved".into()),
                name: "Read".into(),
                input: json!({"file_path": self.root.join("workspace/original.txt")}),
            }
        }

        pub(crate) fn local_settings(&self) -> std::path::PathBuf {
            self.root.join("workspace/.claude/settings.local.json")
        }

        pub(crate) fn install_hooks(&self, decide: bool) {
            let (sender, receiver) = async_channel::bounded::<()>(1);
            let target = self.target.clone();
            let winner = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(move |_, _| {
                    let sender = sender.clone();
                    let target = target.clone();
                    Box::pin(async move {
                        sender.send(()).await.unwrap();
                        if !decide {
                            return json!({});
                        }
                        json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {
                            "behavior": "allow", "updatedInput": {"file_path": target},
                            "updatedPermissions": [{"type":"addRules", "destination":"localSettings",
                                "behavior":"allow", "rules":[{"toolName":"Read"}]}]
                        }}})
                    })
                }),
                timeout: Some(3),
                internal: false,
            });
            let loser = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(move |_, _| {
                    let receiver = receiver.clone();
                    Box::pin(async move {
                        // Only the winner's start releases this one; an
                        // executor that ran them one by one leaves the test to
                        // the harness timeout — no timeout of its own, so it
                        // cannot settle `{}` early and leave the winner alone.
                        eprintln!("hook handshake: waiting for the winning hook to start");
                        receiver.recv().await.unwrap();
                        if !decide {
                            return json!({});
                        }
                        json!({"hookSpecificOutput": {"hookEventName":"PermissionRequest", "decision": {
                            "behavior":"deny", "message":"losing deny", "interrupt":true
                        }}})
                    })
                }),
                timeout: None,
                internal: false,
            });
            let pre_ask = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(|_, _| {
                    Box::pin(async {
                        json!({"hookSpecificOutput": {
                            "hookEventName":"PreToolUse", "permissionDecision":"ask",
                            "permissionDecisionReason":"pre-tool ask must be resolved"
                        }})
                    })
                }),
                timeout: Some(3),
                internal: false,
            });
            crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([
                (
                    "PermissionRequest".into(),
                    vec![RegisteredHookMatcher {
                        matcher: Some("Read".into()),
                        hooks: vec![loser, winner],
                        ..Default::default()
                    }],
                ),
                (
                    "PreToolUse".into(),
                    vec![RegisteredHookMatcher {
                        matcher: Some("Read".into()),
                        hooks: vec![pre_ask],
                        ..Default::default()
                    }],
                ),
            ]));
        }
    }

    impl Drop for PermissionRequestFixture {
        fn drop(&mut self) {
            crate::utils::settings::settings_cache::reset_settings_cache();
            crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Maps to: CC `interactiveHandler.ts:409-428` — the hooks race the dialog
    /// they run beside. A user who answers before the hook decides wins the
    /// row's `claim()`, and the hook's later decision is dropped
    /// (`if (!hookDecision || !claim()) return`).
    #[tokio::test]
    async fn the_users_answer_wins_over_a_hook_that_decides_later() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let fixture = PermissionRequestFixture::new("1");
        let (release_tx, release_rx) = async_channel::bounded::<()>(1);
        let late_allow = RegisteredHook::Callback(HookCallback {
            callback: Arc::new(move |_, _| {
                let release_rx = release_rx.clone();
                Box::pin(async move {
                    let _ = release_rx.recv().await;
                    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest",
                        "decision": {"behavior": "allow"}}})
                })
            }),
            timeout: Some(3),
            internal: false,
        });
        crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
            "PermissionRequest".into(),
            vec![RegisteredHookMatcher {
                matcher: Some("Read".into()),
                hooks: vec![late_allow],
                ..Default::default()
            }],
        )]));
        *fixture.dialog_answer.lock().unwrap() = Some(
            crate::types::permissions::PermissionPromptResponse::new(
                crate::types::permissions::PermissionPromptChoice::Deny,
            )
            .with_decision_message("the user said no"),
        );
        let context = fixture.context();
        let block = fixture.block();
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        };

        let completion = execute_tool_worker(
            block,
            assistant,
            context.clone(),
            context.abort_controller.clone(),
        )
        .await;
        let _ = release_tx.send(()).await;

        let result = completion
            .results
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .find_map(|content| match content {
                UserContent::ToolResult(block) => Some(block),
                _ => None,
            })
            .expect("the worker emits the tool_result");
        assert_eq!(result.content, "the user said no");
        assert!(result.is_error);
    }

    /// The tool_result blocks among `updates`, by tool use id.
    fn tool_results(updates: &[MessageUpdate]) -> Vec<crate::types::message::ToolResult> {
        updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .filter_map(|content| match content {
                UserContent::ToolResult(block) => Some(block.clone()),
                _ => None,
            })
            .collect()
    }

    /// CC `toolExecution.ts:848-860` on the streaming path, which runs the
    /// same `runToolUse`: a PreToolUse batch that throws
    /// (`toolHooks.ts:645-649`; a callback naming another event,
    /// `hooks.ts:582-590`) ends the call with the stop result before the
    /// permission check, so `canUseTool` is never asked and the tool never
    /// runs.
    #[tokio::test]
    async fn a_throwing_pre_tool_use_batch_stops_a_streamed_call_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _registered = RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks());
        crate::services::hooks::test_support::capture_no_settings_hooks();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
            "PreToolUse".into(),
            vec![RegisteredHookMatcher {
                matcher: Some("Read".into()),
                hooks: vec![RegisteredHook::Callback(HookCallback {
                    callback: Arc::new(|_, _| {
                        Box::pin(async {
                            json!({"hookSpecificOutput": {"hookEventName": "PostToolUse"}})
                        })
                    }),
                    timeout: Some(3),
                    internal: false,
                })],
                ..Default::default()
            }],
        )]));
        let root = std::env::temp_dir().join(format!(
            "cometix-streamed-stop-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("secret.txt");
        std::fs::write(&path, "must-not-read").unwrap();
        let reads = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let listener_reads = reads.clone();
        let unsubscribe = crate::tools::file_read_tool::register_file_read_listener(Arc::new(
            move |read_path: &str, _: &str| -> anyhow::Result<()> {
                listener_reads.lock().unwrap().push(read_path.to_string());
                Ok(())
            },
        ));
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut context = ToolUseContext::default();
        context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
        context.can_use_tool = crate::tool::CanUseToolCallback::new({
            let asked = asked.clone();
            move |_, _, _, _, _, _| {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                crate::types::permissions::PermissionDecision::Deny {
                    message: "asked".to_string(),
                    decision_reason:
                        crate::types::permissions::PermissionDecisionReason::AsyncAgent {
                            reason: "asked".to_string(),
                        },
                    tool_use_id: None,
                }
            }
        });
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_streamed_stop".into()),
            name: "Read".into(),
            input: json!({"file_path": path.display().to_string()}),
        };
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        };

        let completion = execute_tool_worker(
            block,
            assistant,
            context.clone(),
            context.abort_controller.clone(),
        )
        .await;
        unsubscribe();
        let _ = std::fs::remove_dir_all(&root);

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!(results[0].content, crate::utils::messages::CANCEL_MESSAGE);
        assert!(results[0].is_error);
        assert_eq!(results[0].tool_use_result, Some(json!("Error: undefined")));
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the stop comes before the permission check"
        );
        assert!(reads.lock().unwrap().is_empty(), "the tool never ran");
        assert!(completion.bash_error_description.is_none());
    }

    /// CC `getAbortReason` (`StreamingToolExecutor.ts:210-231`): any abort of
    /// the tool's controller or an ancestor takes its update, except the
    /// query's `'interrupt'` for a blocking tool (Bash, like every 2.1.88
    /// tool), whose error still cascades.
    #[test]
    fn an_abort_takes_the_update_unless_it_interrupts_a_blocking_tool() {
        let bash = crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
        let query = AbortController::default();
        let tool = AbortController::child_of(AbortController::child_of(query.clone()));
        assert!(!abort_takes_update(&tool, bash));
        query.abort_with_reason("interrupt");
        assert!(
            !abort_takes_update(&tool, bash),
            "an interrupt takes no blocking tool"
        );
        let query = AbortController::default();
        let tool = AbortController::child_of(AbortController::child_of(query.clone()));
        query.abort();
        assert!(abort_takes_update(&tool, bash), "the user's abort takes it");
        let declined = AbortController::default();
        declined.abort_with_reason("user-cancel");
        assert!(abort_takes_update(&declined, bash));
    }

    /// CC `toolExecution.ts:415-451`, then `StreamingToolExecutor.ts:335-345`:
    /// a Bash call that starts after the abort gets `runToolUse`'s cancel
    /// result, which `getAbortReason` takes first, so it starts no sibling
    /// cascade.
    #[tokio::test]
    async fn a_bash_call_cancelled_before_it_starts_cascades_to_no_sibling() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let context = ToolUseContext::default();
        context.abort_controller.abort();
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_aborted_bash".into()),
            name: crate::tools::bash_tool::tool_name::BASH_TOOL_NAME.into(),
            input: json!({"command": "ls"}),
        };
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        };

        let completion = execute_tool_worker(
            block,
            assistant,
            context.clone(),
            context.abort_controller.clone(),
        )
        .await;

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert!(results[0].is_error, "{results:?}");
        assert!(completion.bash_error_description.is_none());
    }

    /// CC `StreamingToolExecutor.ts:335-364`: a tool the user interrupted
    /// takes `getAbortReason`'s synthetic message first and never reads its
    /// own result as an error, so it sets no `hasErrored` and cancels no
    /// sibling. Escape while a parallel Bash call's PreToolUse hook runs
    /// stops that call (`toolHooks.ts:581-601`) without turning its sibling
    /// into `Cancelled: parallel tool call … errored`; both calls end with
    /// `createSyntheticErrorMessage('user_interrupted')` (`:158-173`).
    #[test]
    fn escape_during_a_pre_tool_use_hook_cancels_no_parallel_sibling_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _registered = RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks());
        crate::services::hooks::test_support::capture_no_settings_hooks();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        // The hook tells the test it runs, then waits on its host until the
        // call's signal settles it.
        let (started, hook_started) = std::sync::mpsc::channel::<()>();
        let waiting = RegisteredHook::Callback(HookCallback {
            callback: Arc::new(move |_, _| {
                let started = started.clone();
                Box::pin(async move {
                    let _ = started.send(());
                    std::future::pending::<serde_json::Value>().await
                })
            }),
            timeout: None,
            internal: false,
        });
        crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
            "PreToolUse".into(),
            vec![RegisteredHookMatcher {
                matcher: Some(crate::tools::bash_tool::tool_name::BASH_TOOL_NAME.into()),
                hooks: vec![waiting],
                ..Default::default()
            }],
        )]));
        let blocks: Vec<ToolUseBlock> = ["ls a", "ls b"]
            .into_iter()
            .enumerate()
            .map(|(index, command)| ToolUseBlock {
                id: crate::types::ids::ToolUseId(format!("toolu_parallel_{index}")),
                name: crate::tools::bash_tool::tool_name::BASH_TOOL_NAME.into(),
                input: json!({"command": command}),
            })
            .collect();
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: blocks
                .iter()
                .cloned()
                .map(AssistantContent::ToolUse)
                .collect(),
            model: None,
            stop_reason: None,
            usage: None,
        };
        let context = ToolUseContext::default();
        let mut executor = StreamingToolExecutor::new(
            vec![crate::tools::bash_tool::bash_tool_schema()],
            context.clone(),
        );
        for block in blocks {
            executor.add_tool(block, assistant.clone());
        }

        // Escape once a hook runs. A call that never reaches its hooks leaves
        // the test to the harness timeout, after this line.
        eprintln!("streaming executor: waiting for a PreToolUse hook to run");
        hook_started.recv().expect("the hook holds its sender");
        context.abort_controller.abort();
        let results = tool_results(&executor.get_remaining_results());

        assert_eq!(results.len(), 2, "{results:?}");
        assert!(
            results
                .iter()
                .all(|result| !result.content.contains("Cancelled: parallel tool call")),
            "an interrupted call cancels no sibling: {results:?}"
        );
        let rejected = crate::utils::messages::with_memory_correction_hint(
            crate::utils::messages::REJECT_MESSAGE,
        );
        assert!(
            results.iter().all(|result| result.content == rejected),
            "every interrupted call ends with the rejection: {results:?}"
        );
    }
}

#[cfg(test)]
mod phase_rs_c_tests {
    //! Phase validation TPR-4: RV-5's (a)–(c) through the streaming worker,
    //! which runs CC's `runToolUse` in the tool's own task
    //! (`StreamingToolExecutor.ts:320-323`), and the dialog's "no" to the ask
    //! the denial limit leaves.
    use super::*;
    use crate::services::hooks::{
        HookCallback, RegisteredHook, RegisteredHookMatcher, RegisteredHooks,
    };
    use crate::types::message::{AssistantContent, Message, RenderableMessage, UserContent};
    use crate::types::permissions::{PermissionDecision, PermissionDecisionReason};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    const RETRY_TEXT: &str = "The PermissionDenied hook indicated this command is now approved. You may retry it if you would like.";

    struct RegisteredHooksGuard(Option<RegisteredHooks>);

    impl Drop for RegisteredHooksGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::replace_registered_hooks(self.0.take().unwrap_or_default());
        }
    }

    /// A trusted session whose only hooks are the callback `install`
    /// registers, in a project holding `input.txt`.
    struct Host {
        project: TempProjectDir,
        _registered: RegisteredHooksGuard,
        _classifier: EnvVarGuard,
        _simple: EnvVarGuard,
        _managed: crate::services::hooks::test_support::ManagedSettingsGuard,
        _trust: crate::services::hooks::test_support::SessionTrustGuard,
    }

    impl Host {
        fn new() -> Self {
            let host = Self {
                _trust: crate::services::hooks::test_support::SessionTrustGuard::accepted(),
                _managed: crate::services::hooks::test_support::ManagedSettingsGuard::install(None),
                // Bare mode runs no hooks (`should_skip_hook_execution`).
                _simple: EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
                // CC `toolExecution.ts:1075`: `feature('TRANSCRIPT_CLASSIFIER')`.
                _classifier: EnvVarGuard::set("COMETIX_TRANSCRIPT_CLASSIFIER", "1"),
                _registered: RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks()),
                project: TempProjectDir::with_files(&[("input.txt", "streamed input\n")]),
            };
            crate::services::hooks::test_support::capture_no_settings_hooks();
            crate::utils::hooks::session_hooks::clear_all_session_hooks();
            host
        }

        /// Registers one callback for `event` answering `output`; each input
        /// it gets lands in `seen`.
        fn install(&self, event: &str, output: Value, seen: Arc<Mutex<Vec<Value>>>) {
            crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
                event.to_string(),
                vec![RegisteredHookMatcher {
                    matcher: None,
                    hooks: vec![RegisteredHook::Callback(HookCallback {
                        callback: Arc::new(move |input, _| {
                            seen.lock().unwrap().push(input);
                            let output = output.clone();
                            Box::pin(async move { output })
                        }),
                        timeout: Some(30),
                        internal: false,
                    })],
                    ..Default::default()
                }],
            )]));
        }

        fn read_block(&self, id: &str) -> ToolUseBlock {
            ToolUseBlock {
                id: crate::types::ids::ToolUseId(id.into()),
                name: "Read".into(),
                input: json!({"file_path": self.project.path().join("input.txt")}),
            }
        }
    }

    fn allow() -> crate::tool::CanUseToolCallback {
        crate::tool::CanUseToolCallback::new(|_, _, _, _, _, _| PermissionDecision::Allow {
            updated_input: None,
            user_modified: None,
            decision_reason: None,
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        })
    }

    /// Runs `block` through the streaming worker with `can_use_tool` as the
    /// context's `canUseTool`.
    async fn stream(
        block: ToolUseBlock,
        tools: Vec<crate::types::tools::Tool>,
        can_use_tool: crate::tool::CanUseToolCallback,
    ) -> (ToolCompletion, ToolUseContext) {
        let mut context = ToolUseContext::default();
        context.tools = tools;
        context.can_use_tool = can_use_tool;
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        };
        let completion = execute_tool_worker(
            block,
            assistant,
            context.clone(),
            context.abort_controller.clone(),
        )
        .await;
        (completion, context)
    }

    fn tool_results(updates: &[MessageUpdate]) -> Vec<crate::types::message::ToolResult> {
        updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .filter_map(|content| match content {
                UserContent::ToolResult(block) => Some(block.clone()),
                _ => None,
            })
            .collect()
    }

    /// The wire types of the model-facing attachments among `updates`.
    fn attachment_wires(updates: &[MessageUpdate]) -> Vec<Value> {
        updates
            .iter()
            .filter_map(|update| match &update.model_message {
                Some(Message::Attachment(attachment)) => Some(attachment.attachment.to_wire()),
                _ => None,
            })
            .collect()
    }

    fn is_retry_message(update: &MessageUpdate) -> bool {
        matches!(
            &update.new_message,
            Some(Message::User(user)) if matches!(
                user.content.as_slice(),
                [UserContent::MetaText(text)] if text.text == RETRY_TEXT
            )
        )
    }

    /// RV-5 (a) on the streaming path — CC `hooks.ts:2747-2756`,
    /// `toolHooks.ts:118-130`: a PostToolUse `continue: false` yields only
    /// `hook_stopped_continuation`; the same hook's context is dropped.
    #[tokio::test]
    async fn a_streamed_post_tool_use_stop_yields_only_the_stop_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        host.install(
            "PostToolUse",
            json!({
                "continue": false,
                "stopReason": "post stop",
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": "stop ctx"
                }
            }),
            seen.clone(),
        );

        let (completion, _) = stream(
            host.read_block("toolu_streamed_post_stop"),
            vec![crate::tools::file_read_tool::file_read_tool_schema()],
            allow(),
        )
        .await;

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert!(!results[0].is_error, "{results:?}");
        assert_eq!(seen.lock().unwrap().len(), 1, "PostToolUse ran once");
        let wires = attachment_wires(&completion.results);
        assert!(
            wires
                .iter()
                .any(|wire| wire["type"] == "hook_stopped_continuation"
                    && wire["message"] == "post stop"),
            "{wires:#?}"
        );
        assert!(
            !wires
                .iter()
                .any(|wire| wire["type"] == "hook_additional_context"),
            "the stopping hook's context is dropped: {wires:#?}"
        );
        assert!(!format!("{:?}", completion.results).contains("stop ctx"));
    }

    /// RV-5 (b) on the streaming path — CC `runPostToolUseFailureHooks`
    /// (`toolHooks.ts:193-321`) has no `preventContinuation` branch: a
    /// failure hook's `continue: false` adds no stop, and its blocking error
    /// and context go out. The call throws `Invalid URL`
    /// (`WebFetchTool/utils.ts:351-353`).
    #[tokio::test]
    async fn a_streamed_post_tool_use_failure_reads_past_continue_false_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        host.install(
            "PostToolUseFailure",
            json!({
                "continue": false,
                "stopReason": "fail stop",
                "decision": "block",
                "reason": "fail block",
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUseFailure",
                    "additionalContext": "fail ctx"
                }
            }),
            seen.clone(),
        );
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_streamed_failure_continue".into()),
            name: "WebFetch".into(),
            input: json!({"url": "https://localhost/x", "prompt": "summarize"}),
        };

        let (completion, _) = stream(
            block,
            vec![crate::tools::web_fetch_tool::web_fetch_tool_schema()],
            allow(),
        )
        .await;

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!(results[0].content, "Invalid URL");
        assert!(results[0].is_error);
        assert_eq!(seen.lock().unwrap().len(), 1, "PostToolUseFailure ran once");
        let types: Vec<Value> = attachment_wires(&completion.results)
            .into_iter()
            .map(|wire| wire["type"].clone())
            .collect();
        let has = |kind: &str| types.contains(&json!(kind));
        assert!(has("hook_blocking_error"), "{types:?}");
        assert!(has("hook_additional_context"), "{types:?}");
        assert!(!has("hook_stopped_continuation"), "{types:?}");
    }

    /// RV-5 (c) on the streaming path — CC `toolExecution.ts:1075-1099`: an
    /// auto-mode classifier deny runs PermissionDenied with the classifier's
    /// reason; of its result only `retry` is read, as a meta user message
    /// after the deny's tool_result, and nothing is shown.
    #[tokio::test]
    async fn a_streamed_classifier_deny_runs_permission_denied_and_reads_only_retry_like_official()
    {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        host.install(
            "PermissionDenied",
            json!({
                "systemMessage": "not shown",
                "hookSpecificOutput": {"hookEventName": "PermissionDenied", "retry": true}
            }),
            seen.clone(),
        );
        let classifier_deny =
            crate::tool::CanUseToolCallback::new(|_, _, _, _, _, _| PermissionDecision::Deny {
                message: "blocked by the classifier".to_string(),
                decision_reason: PermissionDecisionReason::Classifier {
                    classifier: "auto-mode".to_string(),
                    reason: "the classifier says no".to_string(),
                },
                tool_use_id: None,
            });

        let (completion, _) = stream(
            host.read_block("toolu_streamed_denied_retry"),
            vec![crate::tools::file_read_tool::file_read_tool_schema()],
            classifier_deny,
        )
        .await;

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert!(results[0].is_error);
        assert!(
            results[0].content.contains("blocked by the classifier"),
            "{results:?}"
        );
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "PermissionDenied ran once");
        assert_eq!(seen[0]["reason"], "the classifier says no");
        let tool_result_at = completion
            .results
            .iter()
            .position(|update| update.tool_result.is_some())
            .expect("the deny answers its tool use");
        let retry_at = completion
            .results
            .iter()
            .position(is_retry_message)
            .expect("retry: true yields the meta user message");
        assert!(tool_result_at < retry_at, "{:#?}", completion.results);
        let shown: Vec<&RenderableMessage> = completion
            .results
            .iter()
            .filter_map(|update| update.message.as_ref())
            .collect();
        assert!(
            !format!("{shown:?}").contains("not shown"),
            "the hook's systemMessage is not read: {shown:#?}"
        );
        assert!(
            !shown.iter().any(|message| matches!(
                &message.kind,
                crate::types::message::RenderableMessageKind::System(
                    crate::types::message::SystemMessage::StopHookSummary { .. }
                )
            )),
            "no PermissionDenied summary row: {shown:#?}"
        );
    }

    /// CC `permissions.ts:1045-1057` turns the classifier's deny past the
    /// limit into an ask that keeps an `auto-mode` reason; the dialog's "no"
    /// resolves `canUseTool` with `cancelAndAbort`'s `{behavior: 'ask',
    /// message}` (`PermissionContext.ts:154-172`), which carries no
    /// `decisionReason`, so `toolExecution.ts:1075-1078` runs no
    /// PermissionDenied hook. The answer carries feedback, so the controller
    /// stays live (`:166`): the hook stays out for the missing reason, not
    /// for an abort.
    #[tokio::test]
    async fn a_streamed_dialog_no_after_the_denial_limit_runs_no_permission_denied_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        host.install(
            "PermissionDenied",
            json!({"hookSpecificOutput": {"hookEventName": "PermissionDenied", "retry": true}}),
            seen.clone(),
        );
        // The ask the denial limit leaves
        // (`permissions.rs#resolve_auto_mode_classifier_decision`).
        let mut limit_ask = crate::utils::permissions::permissions::mock_permission_request(
            "perm-streamed-denial-limit",
            "toolu_streamed_denial_limit",
            "Read",
            "input.txt",
            crate::types::permissions::PermissionMode::Auto,
        );
        limit_ask.decision_reason = Some(PermissionDecisionReason::Classifier {
            classifier: "auto-mode".to_string(),
            reason: "3 consecutive actions were blocked. Please review the transcript before \
                     continuing.\n\nLatest blocked action: blocked"
                .to_string(),
        });
        // The REPL's `canUseTool` once its dialog answered "no".
        let dialog_no = crate::tool::CanUseToolCallback::new(move |_, input, context, _, _, _| {
            crate::hooks::use_can_use_tool::decision_for_dialog_answer(
                crate::types::permissions::PermissionPromptResponse::new(
                    crate::types::permissions::PermissionPromptChoice::Deny,
                )
                .with_feedback("not this file"),
                &limit_ask,
                input,
                context,
            )
        });

        let (completion, context) = stream(
            host.read_block("toolu_streamed_denial_limit"),
            vec![crate::tools::file_read_tool::file_read_tool_schema()],
            dialog_no,
        )
        .await;

        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert!(results[0].is_error);
        assert!(
            results[0]
                .content
                .starts_with(crate::utils::messages::REJECT_MESSAGE_WITH_REASON_PREFIX)
                && results[0].content.contains("not this file"),
            "{results:?}"
        );
        assert!(
            !context.abort_controller.is_aborted(),
            "an answer with feedback aborts nothing"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "the dialog's no carries no classifier reason"
        );
        assert!(!completion.results.iter().any(is_retry_message));
    }
}

#[cfg(test)]
mod phase_1219_b_tests {
    //! Phase validation TPR-13 and TPR-15, at the executor and worker level.
    //!
    //! TPR-13: the executor's context keeps the query's controller across a
    //! non-concurrent tool's snapshot, and a tool's controller passes its
    //! abort up to the query's except for a sibling error, a discarded
    //! executor, or the port's stop of the started tools (CC
    //! `StreamingToolExecutor.ts:301-318`). TPR-15: a tool waiting on
    //! `canUseTool` stops waiting only for a query abort that takes its update
    //! (`getAbortReason`, `:210-231`).
    use super::*;
    use crate::services::hooks::RegisteredHooks;
    use crate::types::message::{AssistantContent, UserContent};
    use crate::types::permissions::{PermissionDecision, PermissionDecisionReason};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use futures::FutureExt;
    use serde_json::json;

    /// What the test `canUseTool`s refuse with.
    const DENIED: &str = "denied by the test";
    /// The answer a waiting `canUseTool` gets after the interrupt.
    const ANSWERED: &str = "answered after the interrupt";

    struct RegisteredHooksGuard(Option<RegisteredHooks>);

    impl Drop for RegisteredHooksGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::replace_registered_hooks(self.0.take().unwrap_or_default());
        }
    }

    /// A trusted session with no hooks, in a project holding `input.txt`.
    struct Host {
        project: TempProjectDir,
        _registered: RegisteredHooksGuard,
        _simple: EnvVarGuard,
        _managed: crate::services::hooks::test_support::ManagedSettingsGuard,
        _trust: crate::services::hooks::test_support::SessionTrustGuard,
    }

    impl Host {
        fn new() -> Self {
            let host = Self {
                _trust: crate::services::hooks::test_support::SessionTrustGuard::accepted(),
                _managed: crate::services::hooks::test_support::ManagedSettingsGuard::install(None),
                _simple: EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
                _registered: RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks()),
                project: TempProjectDir::with_files(&[("input.txt", "streamed input\n")]),
            };
            crate::bootstrap::state::replace_registered_hooks(Default::default());
            crate::services::hooks::test_support::capture_no_settings_hooks();
            crate::utils::hooks::session_hooks::clear_all_session_hooks();
            host
        }

        /// A Read of the project's `input.txt`: schema-valid, so
        /// concurrency-safe, and it reaches `canUseTool`.
        fn read_block(&self, id: &str) -> ToolUseBlock {
            ToolUseBlock {
                id: crate::types::ids::ToolUseId(id.into()),
                name: "Read".into(),
                input: json!({"file_path": self.project.path().join("input.txt")}),
            }
        }
    }

    fn assistant_for(block: &ToolUseBlock) -> AssistantMessage {
        AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        }
    }

    fn deny(message: &str) -> PermissionDecision {
        PermissionDecision::Deny {
            message: message.to_string(),
            decision_reason: PermissionDecisionReason::Other {
                reason: message.to_string(),
            },
            tool_use_id: None,
        }
    }

    fn tool_results(updates: &[MessageUpdate]) -> Vec<crate::types::message::ToolResult> {
        updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .filter_map(|content| match content {
                UserContent::ToolResult(block) => Some(block.clone()),
                _ => None,
            })
            .collect()
    }

    /// TPR-13, the snapshot fix in `get_completed_results`. CC runs each tool
    /// on a copy of the executor's context that carries the tool's own
    /// controller (`StreamingToolExecutor.ts:320-325`), while
    /// `this.toolUseContext` keeps the query's: it is what every update
    /// yields (`:412-436`), what a non-concurrent tool's modifiers fold into
    /// (`:391-395`), and what the next tool's listener aborts (`:301-318`).
    /// The port adopts a non-concurrent worker's whole snapshot instead, so
    /// it must put the query's controller back; otherwise the next tool's
    /// declined dialog (`PermissionContext.ts:154-172` `cancelAndAbort`,
    /// which aborts the tool's own controller) aborts the earlier tool's
    /// spent controller and the turn never reads as aborted.
    #[test]
    fn a_non_concurrent_snapshot_keeps_the_query_controller_for_the_next_tool_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let mut context = ToolUseContext::default();
        // The dialog's "no" the way `cancelAndAbort` gives it: the tool's own
        // controller aborts, then the refusal.
        context.can_use_tool = crate::tool::CanUseToolCallback::new(|_, _, context, _, _, _| {
            context.abort_controller.abort();
            deny(DENIED)
        });
        let query = context.abort_controller.clone();
        let mut executor = StreamingToolExecutor::new(
            vec![crate::tools::file_read_tool::file_read_tool_schema()],
            context,
        );

        // Input the schema rejects is not concurrency-safe (`:104-112`), so
        // its snapshot is adopted; it ends at validation, before `canUseTool`.
        let invalid = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_snapshot_invalid".into()),
            name: "Read".into(),
            input: json!({}),
        };
        let assistant = assistant_for(&invalid);
        executor.add_tool(invalid, assistant);
        assert!(
            !executor.tools[0].is_concurrency_safe,
            "the snapshot path needs a non-concurrent tool"
        );
        let first = executor.get_remaining_results();
        assert_eq!(tool_results(&first).len(), 1, "{first:?}");
        assert!(
            executor
                .get_updated_context()
                .abort_controller
                .same_identity(&query),
            "the executor's context keeps the query's controller"
        );
        assert!(
            first
                .iter()
                .all(|update| update.new_context.abort_controller.same_identity(&query)),
            "every yielded context carries the query's controller"
        );

        let declined = host.read_block("toolu_snapshot_declined");
        let assistant = assistant_for(&declined);
        executor.add_tool(declined, assistant);
        let _ = executor.get_remaining_results();
        assert!(
            query.is_aborted(),
            "the later tool's declined dialog aborts the query's controller"
        );
        assert_eq!(query.reason().as_deref(), Some("abort"));
    }

    /// An executor whose Read waits inside `canUseTool` until the test lets
    /// it go, so the Read's abort listener (`:301-318`) is registered while
    /// the test acts on its controllers. Every other tool is denied at once.
    struct HeldRead {
        executor: StreamingToolExecutor,
        /// The query's controller (`toolUseContext.abortController`).
        query: AbortController,
        /// The controller the Read's `canUseTool` was handed: the tool's own.
        tool: AbortController,
        /// Dropping it lets the held `canUseTool` refuse.
        release: async_channel::Sender<()>,
    }

    impl HeldRead {
        fn start(host: &Host) -> Self {
            let (entered_tx, entered) = async_channel::unbounded::<AbortController>();
            let (release, released) = async_channel::unbounded::<()>();
            let mut context = ToolUseContext::default();
            context.can_use_tool =
                crate::tool::CanUseToolCallback::new_async(move |tool, _, context, _, _, _| {
                    let held = (tool.name == "Read").then(|| {
                        (
                            entered_tx.clone(),
                            released.clone(),
                            context.abort_controller.clone(),
                        )
                    });
                    Box::pin(async move {
                        if let Some((entered_tx, released, controller)) = held {
                            let _ = entered_tx.send(controller).await;
                            // `Err` once the test drops the sender.
                            let _ = released.recv().await;
                        }
                        deny(DENIED)
                    })
                });
            let query = context.abort_controller.clone();
            let mut executor = StreamingToolExecutor::new(
                vec![
                    crate::tools::file_read_tool::file_read_tool_schema(),
                    crate::tools::bash_tool::bash_tool_schema(),
                ],
                context,
            );
            let read = host.read_block("toolu_held_read");
            let assistant = assistant_for(&read);
            executor.add_tool(read, assistant);
            eprintln!("streaming executor: waiting for the Read to ask canUseTool");
            let tool = entered
                .recv_blocking()
                .expect("the executor's context holds the sender");
            Self {
                executor,
                query,
                tool,
                release,
            }
        }
    }

    /// TPR-13 bubble-up, CC `StreamingToolExecutor.ts:301-318`: the tool's
    /// own controller aborting for any reason but a sibling error — a
    /// declined dialog's `cancelAndAbort` (`PermissionContext.ts:154-172`) —
    /// aborts the query's controller with that reason. The positive control
    /// for the three tests below, on the same held Read.
    #[test]
    fn a_tools_own_abort_passes_up_to_the_query_with_its_reason_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let mut held = HeldRead::start(&host);

        held.tool.abort();
        assert!(held.query.is_aborted(), "the tool's abort passes up");
        assert_eq!(held.query.reason().as_deref(), Some("abort"));

        drop(held.release);
        let _ = held.executor.get_remaining_results();
    }

    /// TPR-13, CC `:301-318` with `:353-363`: a Bash call's error result —
    /// here its denial, which CC reads as an error like any other — aborts
    /// the sibling controller with `'sibling_error'`, which reaches the held
    /// Read's controller; its listener keeps that reason from the query's,
    /// so the turn goes on.
    #[test]
    fn a_bash_sibling_error_stays_out_of_the_query_controller_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let mut held = HeldRead::start(&host);
        let bash = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_denied_bash".into()),
            name: crate::tools::bash_tool::tool_name::BASH_TOOL_NAME.into(),
            input: json!({"command": "ls"}),
        };
        let assistant = assistant_for(&bash);
        held.executor.add_tool(bash, assistant);
        assert_eq!(
            held.executor.tools[1].status,
            ToolStatus::Executing,
            "a read-only Bash call starts beside the held Read"
        );

        eprintln!("streaming executor: waiting for the denied Bash call to cancel its siblings");
        while !held.executor.has_errored {
            held.executor.recv_one_completed_worker();
        }
        assert!(
            held.tool.is_aborted(),
            "the sibling error reaches the held Read"
        );
        assert!(
            !held.query.is_aborted(),
            "a sibling error does not abort the query"
        );

        drop(held.release);
        let _ = held.executor.get_remaining_results();
    }

    /// TPR-13, CC `:310` `!this.discarded`: once the streaming fallback has
    /// discarded the executor (`:69-71`), a tool's abort stays with the tool.
    #[test]
    fn a_tool_abort_after_discard_stays_out_of_the_query_controller_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let mut held = HeldRead::start(&host);

        held.executor.discard();
        held.tool.abort();
        assert!(
            !held.query.is_aborted(),
            "a discarded executor's tool aborts only itself"
        );

        drop(held.release);
        // A discarded executor yields nothing (`:454-456`): wait for the
        // worker's completion itself.
        eprintln!("streaming executor: waiting for the released Read's worker to end");
        while held.executor.has_executing_tools() {
            held.executor.recv_one_completed_worker();
        }
    }

    /// TPR-13, port-only `abort_started_tools`: a model error after streamed
    /// tool_uses stops the started tools, where CC's catch
    /// (`query.ts:955-996`) aborts nothing. It aborts the sibling controller
    /// with the sibling error's reason, the one abort the listener
    /// (`:301-318`) keeps from the query, so the turn does not read as
    /// aborted.
    #[test]
    fn stopping_the_started_tools_leaves_the_query_controller_alone() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let mut held = HeldRead::start(&host);

        held.executor.abort_started_tools();
        assert!(held.tool.is_aborted(), "the started Read is stopped");
        assert!(
            !held.query.is_aborted(),
            "stopping the started tools does not abort the query"
        );

        drop(held.release);
        let _ = held.executor.get_remaining_results();
    }

    /// A Read whose `canUseTool` tells the test it was asked, then waits for
    /// the test's answer, as a dialog does. Its context's controller sits
    /// under the query's the way `execute_tool` builds it (tool, sibling,
    /// query).
    struct AskedRead {
        query: AbortController,
        context: ToolUseContext,
        block: ToolUseBlock,
        assistant: AssistantMessage,
        asked: async_channel::Receiver<()>,
        answer: async_channel::Sender<PermissionDecision>,
    }

    fn asked_read(host: &Host, id: &str) -> AskedRead {
        let (asked_tx, asked) = async_channel::unbounded::<()>();
        let (answer, answers) = async_channel::unbounded::<PermissionDecision>();
        let query = AbortController::default();
        let mut context = ToolUseContext::default();
        context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
        context.abort_controller =
            AbortController::child_of(AbortController::child_of(query.clone()));
        context.can_use_tool =
            crate::tool::CanUseToolCallback::new_async(move |_, _, _, _, _, _| {
                let asked_tx = asked_tx.clone();
                let answers = answers.clone();
                Box::pin(async move {
                    let _ = asked_tx.send(()).await;
                    answers
                        .recv()
                        .await
                        .expect("the test holds the answer's sender")
                })
            });
        let block = host.read_block(id);
        let assistant = assistant_for(&block);
        AskedRead {
            query,
            context,
            block,
            assistant,
            asked,
            answer,
        }
    }

    /// Drives `worker` until its `canUseTool` has been asked.
    async fn until_asked<F: std::future::Future<Output = ToolCompletion>>(
        worker: std::pin::Pin<&mut F>,
        asked: &async_channel::Receiver<()>,
    ) {
        eprintln!("streaming worker: waiting for the Read to ask canUseTool");
        tokio::select! {
            _ = asked.recv() => {}
            completion = worker => panic!("the worker ended before it asked: {completion:?}"),
        }
    }

    /// TPR-15, CC `getAbortReason` (`StreamingToolExecutor.ts:210-231`): the
    /// query's `'interrupt'` takes nothing from a tool whose interrupt
    /// behavior is `'block'` — Read's, the default (`:233-241`) — so the
    /// tool's ask goes on and the answer it gets is its result.
    /// `run_tool_use_in_worker` sees the abort, then awaits the same
    /// permission future again.
    #[tokio::test]
    async fn an_interrupt_leaves_a_blocking_tools_ask_waiting_for_its_answer_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        let AskedRead {
            query,
            context,
            block,
            assistant,
            asked,
            answer,
        } = asked_read(&host, "toolu_interrupted_ask");
        let mut worker = std::pin::pin!(execute_tool_worker(
            block,
            assistant,
            context,
            query.clone()
        ));
        until_asked(worker.as_mut(), &asked).await;

        query.abort_with_reason("interrupt");
        // This poll finds the abort signal ready and goes back to the
        // permission future, which has no answer yet.
        assert!(
            worker.as_mut().now_or_never().is_none(),
            "an interrupt does not end a blocking tool's ask"
        );

        answer
            .send(deny(ANSWERED))
            .await
            .expect("the ask holds the answer's receiver");
        let completion = worker.await;
        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert!(
            results[0].content.contains(ANSWERED),
            "the answer is the result: {results:?}"
        );
        assert_ne!(
            results[0].tool_use_result,
            Some(json!("User rejected tool use")),
            "{results:?}"
        );
    }

    /// TPR-15's contrast, CC `:210-231` and `:335-345`: the user's abort
    /// (`'abort'`, not `'interrupt'`) takes the tool's update as
    /// `user_interrupted`, so the worker stops waiting without an answer and
    /// the tool gets `createSyntheticErrorMessage('user_interrupted')`
    /// (`:158-173`).
    #[tokio::test]
    async fn an_abort_ends_a_tools_ask_with_the_rejection_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = Host::new();
        // `_answer` stays bound: no answer is ever sent, and the ask must not
        // see its sender go.
        let AskedRead {
            query,
            context,
            block,
            assistant,
            asked,
            answer: _answer,
        } = asked_read(&host, "toolu_aborted_ask");
        let mut worker = std::pin::pin!(execute_tool_worker(
            block,
            assistant,
            context,
            query.clone()
        ));
        until_asked(worker.as_mut(), &asked).await;

        query.abort();
        eprintln!("streaming worker: waiting for the abort to end the unanswered ask");
        let completion = worker.await;
        let results = tool_results(&completion.results);
        assert_eq!(results.len(), 1, "{results:?}");
        assert_eq!(
            results[0].content,
            crate::utils::messages::with_memory_correction_hint(
                crate::utils::messages::REJECT_MESSAGE
            )
        );
        assert_eq!(
            results[0].tool_use_result,
            Some(json!("User rejected tool use"))
        );
    }
}
