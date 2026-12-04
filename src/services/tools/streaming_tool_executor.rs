//! Streaming parallel tool executor.
//!
//! Maps to: CC `services/tools/StreamingToolExecutor.ts` — the
//! `StreamingToolExecutor` class (`addTool`, `getCompletedResults`,
//! `getRemainingResults`, `discard`) that starts eligible tools while the
//! assistant message is still streaming and drains remaining results afterwards.
//!
//! This Rust port keeps the official file boundary and data model. It can run
//! permission-preapproved tools off-thread and buffers `MessageUpdate`s for the
//! query loop. Interactive permission requests are still surfaced back to the
//! query actor for the existing pause/resume path instead of being awaited
//! inside the executor like React's `useCanUseTool` promise.

use crate::services::tools::tool_execution::{
    ToolContextModifier, find_tool_call, prepare_permission_request_before_prompt, run_tool_use,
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

/// Maps to: CC `services/tools/StreamingToolExecutor.ts`
/// `class StreamingToolExecutor`.
pub struct StreamingToolExecutor {
    tool_definitions: Vec<Tool>,
    tools: Vec<TrackedTool>,
    tool_use_context: ToolUseContext,
    has_errored: bool,
    errored_tool_description: String,
    sibling_abort_controller: AbortController,
    discarded: bool,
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
            discarded: false,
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
        self.discarded = true;
    }

    /// Stops the tools this executor started, through the controller they
    /// all descend from, leaving the turn's own controller alone. Port-only:
    /// when a model error ends the turn after synthetic error results for its
    /// streamed tool_uses (`yieldMissingToolResultBlocks`), the port stops
    /// those tools instead of letting them run unconsumed. CC's catch
    /// (`query.ts:955-996`) aborts nothing, so the turn does not read as
    /// aborted to the REPL (`REPL.tsx:4006-4009`, `:2901-2918`).
    pub(crate) fn abort_started_tools(&self) {
        self.sibling_abort_controller.abort();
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
                let normalized =
                    tool.normalize_input_with_context(&block.input, &self.tool_use_context);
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
        if self.discarded {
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
        if self.discarded {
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
        if self.discarded {
            return;
        }

        let block = self.tools[index].block.clone();
        let assistant_message = self.tools[index].assistant_message.clone();
        let id = self.tools[index].id.clone();
        let query_abort = self.tool_use_context.abort_controller.clone();
        let mut context = self.tool_use_context.clone();
        context.abort_controller = AbortController::child_of(self.sibling_abort_controller.clone());
        let interrupt_behavior = find_tool_call(&block.name)
            .map(|tool| tool.interrupt_behavior())
            .unwrap_or(InterruptBehavior::Block);
        context.mark_in_progress_with_behavior(id.clone(), interrupt_behavior);
        self.tool_use_context
            .mark_in_progress_with_behavior(id.clone(), interrupt_behavior);
        self.tools[index].status = ToolStatus::Executing;

        if self.has_errored || context.abort_controller.is_aborted() {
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
                let update = synthetic_error_update(
                    &tool.block,
                    &tool.assistant_message,
                    &self.tool_use_context,
                    format!("<tool_use_error>{detailed_error}</tool_use_error>"),
                );
                let bash_error_description = (tool.block.name
                    == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME)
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
        if let Some(description) = completion.bash_error_description.clone() {
            self.has_errored = true;
            self.errored_tool_description = description;
            self.sibling_abort_controller.abort();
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
async fn execute_tool_worker(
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
        let modifier = ToolContextModifier::mark_complete(id.clone());
        context = modifier.modify_context(context);
        context_modifiers.push(modifier.clone());
        let update = MessageUpdate {
            message: gate.message,
            model_message: None,
            progress: None,
            tool_result: gate.tool_result,
            new_context: context,
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: gate.forced_choice,
            context_modifier: Some(modifier),
        };
        let bash_error_description = (block.name
            == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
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
    for hook_message in pre_tool_prepare.hook_messages {
        results.push(MessageUpdate {
            message: Some(hook_message),
            model_message: None,
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }
    for model_message in pre_tool_prepare.hook_model_messages {
        results.push(MessageUpdate {
            message: None,
            model_message: Some(model_message),
            progress: None,
            tool_result: None,
            new_context: context.clone(),
            permission_request: None,
            blocked_on_permission: false,
            forced_choice: None,
            context_modifier: None,
        });
    }
    let mut request = pre_tool_prepare.request;
    let hook_choice = crate::services::tools::tool_execution::merge_forced_permission_choices(
        pre_tool_prepare.forced_choice,
        gate.forced_choice,
    );
    // An ask the asker stops waiting on ends with the query's interrupt, the
    // way the serial path drops it (`query.rs#wait_for_permission_decision`):
    // the REPL row is withdrawn, the SDK request cancelled, and the engine's
    // wrapper records the deny CC's `catch` would have returned
    // (`query_engine.rs#wrapped_can_use_tool`). A resolution already in wins.
    let mut interrupted = query_abort.signal();
    let required = tokio::select! {
        biased;
        required = crate::services::tools::tool_execution::apply_required_can_use_tool_after_hooks(
            request,
            &context,
            Some(&assistant_message),
            hook_choice,
            pre_tool_prepare.hook_supplied_updated_input,
        ) => required,
        _ = interrupted.aborted() => {
            // The query's abort branch pairs the tool use with its
            // interrupted result.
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
        }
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
            let modifier = ToolContextModifier::mark_complete(id.clone());
            context = modifier.modify_context(context);
            context_modifiers.push(modifier.clone());
            results.push(MessageUpdate {
                message: failed.message,
                model_message: None,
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
                bash_error_description: (block.name
                    == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME)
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
        pre_tool_prevent_continuation,
        pre_tool_stop_reason.as_deref(),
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
    let bash_error_description = (block.name == crate::tools::bash_tool::tool_name::BASH_TOOL_NAME
        && is_error_tool_result(update.tool_result.as_ref()))
    .then(|| StreamingToolExecutor::get_tool_description(&block));
    results.push(update);

    // Official yield order is primary tool_result, PostToolUse feedback, then
    // supplemental ToolResult.newMessages.
    for trailing_message in result.post_tool_messages {
        results.push(MessageUpdate {
            message: Some(trailing_message),
            model_message: None,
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
            model_message: Some(new_message),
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
        progress: Some(progress),
        tool_result: None,
        new_context: context.clone(),
        permission_request: None,
        blocked_on_permission: false,
        forced_choice: None,
        context_modifier: None,
    }
}

/// Maps to: CC `services/tools/StreamingToolExecutor.ts:153-209`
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
        "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.".to_string()
    } else if reason.starts_with("<tool_use_error>") {
        reason
    } else {
        format!("<tool_use_error>{reason}</tool_use_error>")
    };
    // CC's synthetic message is `createUserMessage` with a tool_result block,
    // `is_error: true` for rejection and error alike, and every branch records
    // its own string as `toolUseResult` regardless of tool
    // (`StreamingToolExecutor.ts:153-209`); reject renders from the sentinel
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
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_else(|| "tool worker panicked".to_string())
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
mod tests {
    use super::*;
    use crate::tool::ToolPermissionContext;
    use crate::types::message::{AssistantContent, StopReason};
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    fn assistant_with_block(block: ToolUseBlock) -> AssistantMessage {
        AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block)],
            model: None,
            stop_reason: Some(StopReason::ToolUse),
            usage: None,
        }
    }

    fn bash_block(id: &str, command: &str) -> ToolUseBlock {
        ToolUseBlock {
            id: crate::types::ids::ToolUseId(id.to_string()),
            name: "Bash".to_string(),
            input: serde_json::json!({ "command": command }),
        }
    }

    #[test]
    fn streaming_add_tool_classifies_semantically_parsed_input_like_official() {
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);
        let valid = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_semantic_read".to_string()),
            name: "Read".to_string(),
            input: serde_json::json!({
                "file_path": "Cargo.toml",
                "offset": "0",
                "limit": "1"
            }),
        };
        executor.add_tool(valid.clone(), assistant_with_block(valid));
        assert!(executor.tools[0].is_concurrency_safe);

        let invalid = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_invalid_semantic_read".to_string()),
            name: "Read".to_string(),
            input: serde_json::json!({
                "file_path": "Cargo.toml",
                "offset": "1e3"
            }),
        };
        executor.add_tool(invalid.clone(), assistant_with_block(invalid));
        assert!(!executor.tools[1].is_concurrency_safe);
    }

    /// CC MCP tool `isConcurrencySafe()` is the server tool's `readOnlyHint`
    /// (`client.ts:1795-1797`), read off the tool: the context carries no MCP
    /// state to look it up in.
    #[test]
    fn streaming_add_tool_classifies_mcp_tools_by_read_only_hint() {
        let tools = [("lookup", true), ("write", false)]
            .into_iter()
            .map(|(name, read_only_hint)| {
                crate::services::mcp::client::mcp_tool_for_test(
                    "docs",
                    serde_json::json!({
                        "name": name,
                        "inputSchema": {"type": "object"},
                        "annotations": {"readOnlyHint": read_only_hint}
                    }),
                )
            })
            .collect();
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_tools(tools);
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);
        // MCPTool's schema is a passthrough object: any object parses, a
        // non-object does not.
        for (name, input) in [
            ("mcp__docs__lookup", serde_json::json!({})),
            ("mcp__docs__write", serde_json::json!({})),
            ("mcp__docs__lookup", serde_json::json!("not an object")),
        ] {
            let block = ToolUseBlock {
                id: crate::types::ids::ToolUseId(format!("toolu_{}", executor.tools.len())),
                name: name.to_string(),
                input,
            };
            executor.add_tool(block.clone(), assistant_with_block(block));
        }
        assert!(executor.tools[0].is_concurrency_safe);
        assert!(!executor.tools[1].is_concurrency_safe);
        assert!(!executor.tools[2].is_concurrency_safe);
    }

    /// CC `StreamingToolExecutor.ts:320-323` runs `runToolUse` — and its
    /// `canUseTool`, ask included — in the tool's own task. With print's bare
    /// `canUseTool` (none installed) the ask is the refusal, and the tool's
    /// result carries it; nothing waits on the query loop.
    #[test]
    fn streaming_executor_resolves_an_unanswered_ask_in_the_tool_task() {
        let block = bash_block("toolu_stream_bash", "printf streaming");
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert!(updates.iter().all(|update| !update.blocked_on_permission));
        let result = updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .find_map(|content| match content {
                crate::types::message::UserContent::ToolResult(result) => Some(result),
                _ => None,
            })
            .expect("the refused tool's result");
        assert_eq!(result.tool_use_id.0, "toolu_stream_bash");
        assert!(result.is_error);
    }

    /// An ask the context's `canUseTool` answers is waited for in the tool's
    /// task, and the tool runs once it is allowed.
    #[tokio::test]
    async fn streaming_executor_waits_for_the_answer_inside_the_tool_task() {
        use crate::types::permissions::{PermissionPromptChoice, PermissionPromptResponse};
        let block = bash_block("toolu_stream_resume", "printf streaming-resume");
        let assistant = assistant_with_block(block.clone());
        let mut context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        context.can_use_tool = crate::tool::CanUseToolCallback::new_async_fallible(
            |tool, input, context, assistant_message, tool_use_id, force_decision| {
                Box::pin(async move {
                    let result = crate::hooks::use_can_use_tool::has_permissions_or_forced(
                        tool,
                        input,
                        context,
                        assistant_message,
                        tool_use_id,
                        force_decision,
                    )
                    .await;
                    let crate::hooks::use_can_use_tool::CanUseToolResult::Ask(request) = result
                    else {
                        return result.into_decision();
                    };
                    Ok(crate::hooks::use_can_use_tool::decision_for_dialog_answer(
                        PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce),
                        &request,
                        input,
                        context,
                    ))
                })
            },
        );
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert!(updates.iter().all(|update| !update.blocked_on_permission));
        assert!(updates.iter().any(|update| update.tool_result.is_some()));
        assert!(
            executor
                .get_updated_context()
                .in_progress_tool_use_ids
                .is_empty()
        );
    }

    #[test]
    fn streaming_executor_discard_drops_buffered_results() {
        let block = bash_block("toolu_stream_discard", "echo discarded");
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        executor.discard();

        assert!(executor.get_completed_results().is_empty());
        assert!(executor.get_remaining_results().is_empty());
    }

    #[test]
    fn streaming_executor_unknown_tool_yields_error_tool_result() {
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_unknown".to_string()),
            name: "DefinitelyMissingTool".to_string(),
            input: serde_json::json!({"value": 1}),
        };
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        let mut executor = StreamingToolExecutor::new(Vec::new(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert_eq!(updates.len(), 1);
        assert!(!updates[0].blocked_on_permission);
        let request: Option<&crate::types::permissions::PermissionRequest> =
            updates[0].permission_request.as_ref();
        assert!(request.is_none());
        let tool_result = updates[0].tool_result.as_ref().expect("tool_result");
        match &tool_result.content[0] {
            crate::types::message::UserContent::ToolResult(result) => {
                assert_eq!(result.tool_use_id.0, "toolu_stream_unknown");
                assert!(result.is_error);
                assert!(
                    result
                        .content
                        .contains("No such tool available: DefinitelyMissingTool")
                );
            }
            other => panic!("unexpected content: {other:?}"),
        }
    }

    #[test]
    fn streaming_executor_runs_preallowed_read_tool_to_tool_result() {
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_read".to_string()),
            name: "Read".to_string(),
            input: serde_json::json!({"file_path": "Cargo.toml"}),
        };
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert!(updates.iter().any(|update| update.tool_result.is_some()));
        assert!(updates.iter().all(|update| !update.blocked_on_permission));
        assert!(
            executor
                .get_updated_context()
                .in_progress_tool_use_ids
                .is_empty()
        );
    }

    #[test]
    fn sync_tool_use_context_preserves_live_read_handle_identities() {
        let context = ToolUseContext::default();
        let live_cache = context.read_file_state.clone();
        let live_nested = context
            .nested_memory_attachment_triggers
            .as_ref()
            .unwrap()
            .clone();
        let live_dynamic = context.dynamic_skill_dir_triggers.as_ref().unwrap().clone();
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        live_nested.add("nested-live".to_string());
        live_dynamic.add("dynamic-live".to_string());
        let stale = ToolUseContext::default();
        executor.sync_tool_use_context(stale);
        let synced = executor.get_updated_context();

        assert!(synced.read_file_state.same_identity(&live_cache));
        assert!(
            synced
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .same_identity(&live_nested)
        );
        assert!(
            synced
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .same_identity(&live_dynamic)
        );
        assert!(
            synced
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .contains("nested-live")
        );
        assert!(
            synced
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .contains("dynamic-live")
        );
    }

    #[test]
    fn concurrent_reads_merge_state_nested_and_dynamic_skill_effects() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        crate::skills::load_skills_dir::clear_dynamic_skills();
        struct DynamicSkillsRestore;
        impl Drop for DynamicSkillsRestore {
            fn drop(&mut self) {
                crate::skills::load_skills_dir::clear_dynamic_skills();
            }
        }
        let _dynamic_skills_restore = DynamicSkillsRestore;
        let root = std::env::temp_dir().join(format!(
            "cometix-streaming-read-effects-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut blocks = Vec::new();
        for (index, branch) in ["a", "b"].into_iter().enumerate() {
            let branch_root = root.join(branch);
            let skill_dir = branch_root.join(".claude/skills");
            let source = branch_root.join("src/value.txt");
            std::fs::create_dir_all(skill_dir.join(format!("skill-{branch}"))).unwrap();
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(
                skill_dir.join(format!("skill-{branch}/SKILL.md")),
                format!("# Skill {branch}"),
            )
            .unwrap();
            std::fs::write(&source, format!("value-{branch}\n")).unwrap();
            blocks.push(ToolUseBlock {
                id: crate::types::ids::ToolUseId(format!("toolu-read-{index}")),
                name: "Read".to_string(),
                input: serde_json::json!({"file_path": source.display().to_string()}),
            });
        }
        // The reads are an agent's, registered with its override `root` as
        // its run would be, so the consistency check in each worker compares
        // the task-local it re-entered with that.
        let agent_id = format!("agent-concurrent-reads-{}", uuid::Uuid::new_v4().simple());
        let _registration = crate::utils::cwd::register_agent_cwd(&agent_id, Some(&root), None);
        let mut context = ToolUseContext::default().with_agent_id(Some(agent_id));
        // CC filesystem.ts allWorkingDirectories: cwd override alone grants no access.
        // This concurrency fixture explicitly authorizes the temporary workspace.
        *context.tool_permission_context_mut() =
            crate::utils::permissions::permission_update::apply_permission_update(
                &context.get_app_state().tool_permission_context,
                &crate::types::permissions::PermissionUpdate::AddDirectories {
                    directories: vec![root.to_string_lossy().into_owned()],
                    destination: crate::types::permissions::PermissionUpdateDestination::Session,
                },
            );
        context.tools = crate::tools::get_tools(&context.get_app_state().tool_permission_context);
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);
        // An agent's override (AgentTool's `wrapWithCwd`); the workers capture
        // the task-local when `add_tool` spawns them.
        let updates = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(crate::utils::cwd::run_with_cwd_override(
                root.clone(),
                async {
                    for block in blocks {
                        executor.add_tool(block.clone(), assistant_with_block(block));
                    }
                    executor.get_remaining_results()
                },
            ));
        assert_eq!(
            updates
                .iter()
                .filter(|update| update.tool_result.is_some())
                .count(),
            2
        );
        let merged = executor.get_updated_context();
        assert_eq!(merged.read_file_state.len(), 2);
        assert_eq!(
            merged
                .nested_memory_attachment_triggers
                .as_ref()
                .map(crate::tool::SharedOrderedTriggerSet::len),
            Some(2)
        );
        assert_eq!(
            merged
                .dynamic_skill_dir_triggers
                .as_ref()
                .map(crate::tool::SharedOrderedTriggerSet::len),
            Some(2)
        );
        assert!(
            updates
                .iter()
                .any(|update| update.new_context.read_file_state.len() == 2)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `StreamingToolExecutor` starts each tool as a continuation of the
    /// agent's query, so the gate and `tool.call` read the agent's `getCwd()`
    /// (ALS). Each worker here is a fresh thread with its own runtime; it sees
    /// the override only because it re-enters the stores captured when
    /// `add_tool` spawned it. The agent is registered in the agent cwd
    /// registry with that override, so the tool-execution consistency check
    /// runs in the worker and passes on this normal path; a worker that lost
    /// the capture fails the check, which surfaces as a tool error result.
    #[test]
    fn streaming_tool_worker_sees_the_agents_cwd_override_in_gate_and_call() {
        use crate::services::tools::tool_execution::{
            CWD_PROBE_TOOL_NAME, cwd_probe_seen, cwd_probe_tool,
        };
        let probe = format!("streaming-{}", uuid::Uuid::new_v4().simple());
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_cwd_probe".to_string()),
            name: CWD_PROBE_TOOL_NAME.to_string(),
            input: serde_json::json!({ "probe": probe }),
        };
        let worktree = std::path::PathBuf::from("/worktrees/streaming-agent");
        let agent_id = format!("agent-streaming-{}", uuid::Uuid::new_v4().simple());
        let _registration = crate::utils::cwd::register_agent_cwd(&agent_id, Some(&worktree), None);
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_tools(vec![cwd_probe_tool()])
            .with_agent_id(Some(agent_id));
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        let updates = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(crate::utils::cwd::run_with_cwd_override(
                worktree.clone(),
                async {
                    executor.add_tool(block.clone(), assistant_with_block(block));
                    executor.get_remaining_results()
                },
            ));

        let content = updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| &message.content)
            .find_map(|content| match content {
                crate::types::message::UserContent::ToolResult(result) => {
                    Some(result.content.clone())
                }
                _ => None,
            })
            .expect("probe tool_result");
        assert_eq!(content, worktree.display().to_string());
        assert_eq!(
            cwd_probe_seen(&probe),
            vec![("validate", worktree.clone()), ("call", worktree)]
        );
    }

    #[test]
    fn streaming_executor_aborted_context_yields_synthetic_tool_result() {
        let block = bash_block("toolu_stream_abort", "echo interrupted");
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        context.abort_controller.abort();
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert_eq!(updates.len(), 1);
        assert!(!updates[0].blocked_on_permission);
        assert!(updates[0].permission_request.is_none());
        let tool_result = updates[0].tool_result.as_ref().expect("tool_result");
        match &tool_result.content[0] {
            crate::types::message::UserContent::ToolResult(result) => {
                assert_eq!(result.tool_use_id.0, "toolu_stream_abort");
                assert!(result.is_error);
                assert!(result.content.contains("doesn't want to proceed"));
            }
            other => panic!("unexpected content: {other:?}"),
        }
    }

    #[test]
    fn streaming_read_synthetic_raw_tool_use_result_matches_official() {
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_read_abort".to_string()),
            name: "Read".to_string(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
        };
        let assistant = assistant_with_block(block.clone());
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default());
        context.abort_controller.abort();
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert_eq!(updates.len(), 1);
        let tool_result = updates[0].tool_result.as_ref().expect("tool_result");
        assert!(matches!(
            tool_result.content.first(),
            Some(crate::types::message::UserContent::ToolResult(result))
                if result.tool_use_result == Some(serde_json::json!("User rejected tool use"))
        ));
        // The synthetic Read error records its raw string on the row.
        assert!(matches!(
            updates[0].message.as_ref().map(|message| &message.kind),
            Some(crate::types::message::RenderableMessageKind::User { message }) if matches!(
                message.first_content_block(),
                Some(crate::types::message::UserContent::ToolResult(result))
                    if result.tool_use_result
                        == Some(serde_json::json!("User rejected tool use"))
            )
        ));
    }

    #[test]
    fn streaming_executor_applies_always_allow_rule_without_prompting() {
        let block = bash_block("toolu_stream_bash_allowed", "printf streaming-allowed");
        let assistant = assistant_with_block(block.clone());
        let mut permission_context = ToolPermissionContext::default();
        permission_context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash",
                Some("printf streaming-allowed".to_string()),
            )],
        );
        let context = ToolUseContext::with_permission_context(permission_context);
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert!(updates.iter().all(|update| !update.blocked_on_permission));
        assert!(updates.iter().any(|update| update.tool_result.is_some()));
    }

    #[test]
    fn streaming_executor_replays_skill_context_modifier_onto_the_shared_context() {
        // Maps to: CC `StreamingToolExecutor.ts:379-395` — the tool's own
        // `contextModifier` is collected while its updates drain and then
        // applied to `this.toolUseContext`, so `getUpdatedContext()` (which
        // `query.rs` adopts) carries it into every tool started afterwards.
        //
        // Old shape: `SkillTool` produced no modifier, so the executor's
        // context came out of a skill call byte-identical and the Bash
        // assertion below stayed `true`.
        use std::io::Write;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-streaming-skill-modifier-{}",
            uuid::Uuid::new_v4()
        ));
        let skill_file = root
            .join(".claude")
            .join("skills")
            .join("ship")
            .join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&skill_file).unwrap();
        file.write_all(
            b"---\ndescription: Ship\nallowed-tools: Bash(printf *)\nmodel: opus\n---\nShip body",
        )
        .unwrap();
        let project = PinnedProjectDir::at(&root);

        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_skill".to_string()),
            name: "Skill".to_string(),
            input: serde_json::json!({"skill": "ship"}),
        };
        let assistant = assistant_with_block(block.clone());
        let mut permission_context = ToolPermissionContext::default();
        permission_context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Skill", None,
            )],
        );
        let mut context = ToolUseContext::with_permission_context(permission_context);
        context.main_loop_model = Some("claude-sonnet-4-5".to_string());

        let later_bash = crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-later-bash".to_string(),
            "toolu_later_bash".to_string(),
            crate::tools::bash_tool::tool_name::BASH_TOOL_NAME.to_string(),
            "printf hi".to_string(),
            serde_json::json!({"command": "printf hi"}),
            crate::types::permissions::PermissionMode::Default,
        );
        assert!(
            crate::services::tools::tool_execution::should_ask_permission_request(
                &later_bash,
                &context
            ),
            "pre-skill executor context must still ask for Bash(printf ...)"
        );

        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);
        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();
        let updated = executor.get_updated_context();

        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        assert!(updates.iter().all(|update| !update.blocked_on_permission));
        assert!(
            !crate::services::tools::tool_execution::should_ask_permission_request(
                &later_bash,
                &updated
            ),
            "the skill's allowed-tools must widen tools started after it in the turn"
        );
        // The skill's model was resolved when it loaded
        // (`loadSkillsDir.ts:220-225`).
        assert_eq!(
            updated.main_loop_model,
            Some(crate::utils::model::model::parse_user_specified_model(
                "opus"
            ))
        );
    }

    #[test]
    fn streaming_executor_buffers_running_progress_updates() {
        let command = "for i in 1 2 3; do echo progress-$i; sleep 1.2; done";
        let block = bash_block("toolu_stream_bash_progress", command);
        let assistant = assistant_with_block(block.clone());
        let mut permission_context = ToolPermissionContext::default();
        permission_context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash", None,
            )],
        );
        let context = ToolUseContext::with_permission_context(permission_context);
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(block, assistant);
        let updates = executor.get_remaining_results();

        assert!(updates.iter().any(|update| matches!(
            update.progress,
            Some(crate::types::tools::ToolProgress::BashProgress {
                ref parent_tool_use_id,
                ref tool_use_id,
                ..
            }) if parent_tool_use_id.0 == "toolu_stream_bash_progress"
                && tool_use_id == "bash-progress-0"
        )));
        assert!(updates.iter().any(|update| update.tool_result.is_some()));
    }

    #[cfg(unix)]
    #[test]
    fn streaming_executor_aborts_running_sibling_after_bash_error() {
        // Two read-only commands, so both run at once. Each reads a FIFO the
        // test holds open, read and write (the opens wait for no peer) and
        // close-on-exec (the shells do not inherit it). The first fails only
        // once the test writes its line, after both have started; the sibling
        // reads a FIFO the test never writes, so only the abort ends it, and
        // one left running leaves the test to the harness timeout. However the
        // test process ends, the handles close and both reads see end of file,
        // so neither is left behind (the product's shells have their own
        // process groups, which the harness does not kill).
        let root = std::env::temp_dir().join(format!(
            "cometix-stream-sibling-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let hold_open = |path: &std::path::Path| {
            use std::os::unix::fs::OpenOptionsExt as _;
            let fifo = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(path)
                .unwrap()
        };
        let gate = root.join("gate");
        let hold = root.join("hold");
        let mut gate_holder = hold_open(&gate);
        let hold_holder = hold_open(&hold);
        let first_command = format!("head -n 1 '{}'; false", gate.display());
        let second_command = format!("cat '{}'", hold.display());
        let first_block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_bash_timeout".to_string()),
            name: "Bash".to_string(),
            input: serde_json::json!({ "command": first_command }),
        };
        // The longest timeout the schema allows, past the harness timeout:
        // Bash's two-minute default would end the sibling first.
        let second_block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu_stream_bash_sibling".to_string()),
            name: "Bash".to_string(),
            input: serde_json::json!({ "command": second_command, "timeout": 600000 }),
        };
        let mut permission_context = ToolPermissionContext::default();
        permission_context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash", None,
            )],
        );
        let context = ToolUseContext::with_permission_context(permission_context);
        let mut executor = StreamingToolExecutor::new(context.tools.clone(), context);

        executor.add_tool(first_block.clone(), assistant_with_block(first_block));
        executor.add_tool(second_block.clone(), assistant_with_block(second_block));
        // Both are executing: concurrency-safe tools start as they are added.
        // The results alone cannot show the abort, as an executing sibling's
        // result becomes the synthetic cancel whatever ended it.
        {
            use std::io::Write as _;
            gate_holder.write_all(b"\n").unwrap();
        }
        eprintln!("streaming executor: waiting for the first error to abort the running sibling");
        let updates = executor.get_remaining_results();
        drop(gate_holder);
        drop(hold_holder);
        let _ = std::fs::remove_dir_all(&root);

        let tool_result_contents = updates
            .iter()
            .filter_map(|update| update.tool_result.as_ref())
            .flat_map(|message| message.content.iter())
            .filter_map(|content| match content {
                crate::types::message::UserContent::ToolResult(result) => {
                    Some(result.content.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();

        assert!(
            tool_result_contents
                .iter()
                .any(|content| content.contains("Exit code 1")),
            "tool results: {tool_result_contents:#?}"
        );
        assert!(
            tool_result_contents
                .iter()
                .any(|content| content.contains("Cancelled: parallel tool call Bash(")),
            "tool results: {tool_result_contents:#?}"
        );
    }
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
            });
            let loser = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(move |_, _| {
                    let receiver = receiver.clone();
                    Box::pin(async move {
                        // Only the winner's start releases this one; an
                        // executor that ran them one by one leaves the test to
                        // the harness timeout.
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
                timeout: Some(3),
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

    /// Maps to: CC `useCanUseTool.tsx:190-216` and `coordinatorHandler.ts` — an
    /// asker with `awaitAutomatedChecksBeforeDialog` (a background agent that
    /// may prompt) awaits its PermissionRequest hooks before any dialog: a
    /// hook that decides leaves the user uninterrupted.
    #[tokio::test]
    async fn a_background_agent_awaits_its_hooks_before_any_dialog() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let fixture = PermissionRequestFixture::new("1");
        fixture.install_hooks(true);
        let context = fixture.context();
        context
            .tool_permission_context_mut()
            .await_automated_checks_before_dialog = true;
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

        assert!(
            fixture.dialog_rows.lock().unwrap().is_empty(),
            "the hook decided before any dialog went up"
        );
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
        assert!(!result.is_error, "{}", result.content);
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

    /// CC PermissionContext.handleHookAllow resolves whole-tool Ask rules;
    /// persistPermissions ignores ordinary disk errors but publishes the grant.
    #[tokio::test]
    async fn streaming_permission_request_hook_resolution_and_persistence_matches_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        for (decide, writes, ordinary_io_failure) in [
            (true, "1", false),
            (true, "1", true),
            (true, "0", false),
            (false, "1", false),
        ] {
            let fixture = PermissionRequestFixture::new(writes);
            fixture.install_hooks(decide);
            if !decide {
                // No hook decides, so the dialog has to: a system refusal,
                // which leaves the turn running.
                *fixture.dialog_answer.lock().unwrap() = Some(
                    crate::types::permissions::PermissionPromptResponse::new(
                        crate::types::permissions::PermissionPromptChoice::Deny,
                    )
                    .with_decision_message("left to the dialog"),
                );
            }
            if ordinary_io_failure {
                // A directory where the canonical writer expects a file is a
                // real ordinary I/O failure, unrelated to the explicit no-write gate.
                std::fs::create_dir_all(fixture.local_settings()).unwrap();
            }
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
            assert!(
                !context.abort_controller.is_aborted(),
                "the losing deny cannot interrupt"
            );
            let final_context = &completion
                .results
                .last()
                .expect("worker completion")
                .new_context;
            assert!(!final_context.abort_controller.is_aborted());
            assert!(
                final_context
                    .get_app_state()
                    .tool_permission_context
                    .always_ask_rules
                    .get(&PermissionRuleSource::Session)
                    .is_some_and(|rules| rules.contains(&PermissionRuleValue::new("Read", None))),
                "the whole-tool Ask remains; resolving this request does not remove it"
            );
            // `interactiveHandler.ts:92`: the row goes up first either way.
            assert_eq!(
                *fixture.dialog_rows.lock().unwrap(),
                vec!["toolu_pr_resolved".to_string()]
            );
            if !decide {
                // No hook decided: the dialog's answer settled the ask.
                assert!(!fixture.local_settings().exists());
                continue;
            }
            assert!(
                fixture.dialog_queue.lock().unwrap().is_empty(),
                "the hook's decision takes the row it won off the queue"
            );
            assert!(
                completion
                    .results
                    .iter()
                    .all(|update| !update.blocked_on_permission),
                "a PermissionRequest decision resolves both the rule Ask and earlier PreToolUse Ask"
            );
            let result = completion
                .results
                .iter()
                .filter_map(|update| update.tool_result.as_ref())
                .flat_map(|message| &message.content)
                .find_map(|content| match content {
                    UserContent::ToolResult(block) => Some(block),
                    _ => None,
                })
                .expect("actual model tool_result");
            if writes == "0" {
                assert!(result.is_error);
                assert_eq!(
                    result.content,
                    crate::tools::shared::write_gate::PERMISSION_PERSISTENCE_DISABLED_ERROR
                );
                assert!(!fixture.local_settings().exists());
                assert!(
                    final_context
                        .get_app_state()
                        .tool_permission_context
                        .always_allow_rules
                        .is_empty()
                );
                assert!(final_context.read_file_state.get(&fixture.target).is_none());
                continue;
            }
            assert!(
                !result.is_error,
                "actual Read should run: {}",
                result.content
            );
            assert!(
                result
                    .content
                    .contains("PermissionRequest authorized exact content")
            );
            assert!(!result.content.contains("must not read original"));
            let raw = result.tool_use_result.as_ref().expect("Read raw result");
            assert_eq!(raw["file"]["filePath"], json!(fixture.target));
            assert!(completion.results.iter().any(|update| matches!(
                update.model_message.as_ref(), Some(crate::types::message::Message::Attachment(attachment))
                if attachment.attachment == crate::types::message::Attachment::HookPermissionDecision {
                    decision: "allow".into(), tool_use_id: "toolu_pr_resolved".into(), hook_event: "PermissionRequest".into(),
                }
            )), "the final decision retains its PermissionRequest Hook reason");
            assert_eq!(
                final_context
                    .get_app_state()
                    .tool_permission_context
                    .always_allow_rules
                    .get(&PermissionRuleSource::LocalSettings),
                Some(&vec![PermissionRuleValue::new("Read", None)])
            );
            if ordinary_io_failure {
                assert!(fixture.local_settings().is_dir());
            } else {
                let persisted: serde_json::Value = serde_json::from_str(
                    &std::fs::read_to_string(fixture.local_settings()).unwrap(),
                )
                .unwrap();
                assert_eq!(persisted["permissions"]["allow"], json!(["Read"]));
            }
        }
    }

    #[tokio::test]
    async fn streaming_permission_request_hook_deny_model_result_matches_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(Some(
            r#"{"allowManagedHooksOnly":true}"#,
        ));
        let _registered = RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks());
        for reason in [Some("streaming policy denied"), Some(""), None] {
            let mut decision = json!({"behavior": "deny"});
            if let Some(reason) = reason {
                decision["message"] = json!(reason);
            }
            // SDK callbacks enter the production registered-hook loader. No shell
            // subprocess or test-only substitute for execute_tool_worker is used.
            crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
                "PermissionRequest".into(),
                vec![RegisteredHookMatcher {
                    matcher: Some("Read".into()),
                    hooks: vec![RegisteredHook::Callback(HookCallback {
                        callback: Arc::new(move |_, _| {
                            let decision = decision.clone();
                            Box::pin(async move {
                                json!({"hookSpecificOutput": {
                                    "hookEventName": "PermissionRequest", "decision": decision
                                }})
                            })
                        }),
                        timeout: Some(3),
                    })],
                    ..Default::default()
                }],
            )]));
            let mut permission_context = crate::tool::ToolPermissionContext::default();
            permission_context.always_ask_rules.insert(
                PermissionRuleSource::Session,
                vec![PermissionRuleValue::new("Read", None)],
            );
            let mut context = ToolUseContext::with_permission_context(permission_context);
            context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
            // The REPL's `canUseTool`: its row goes up first and the hook,
            // deciding, takes it back down (`interactiveHandler.ts:92`, `:420`).
            let dialog_queue = Arc::new(std::sync::Mutex::new(Vec::<ToolUseConfirm>::new()));
            let applied = dialog_queue.clone();
            context.can_use_tool = crate::hooks::use_can_use_tool::use_can_use_tool(
                crate::utils::swarm::leader_permission_bridge::SetToolUseConfirmQueueFn::new(
                    move |updater| {
                        let mut queue = applied.lock().unwrap();
                        *queue = updater(std::mem::take(&mut *queue));
                    },
                ),
                crate::utils::swarm::leader_permission_bridge::SetToolPermissionContextFn::new({
                    let store = context.app_store.store_for_tasks().clone();
                    move |next, _| {
                        store.replace_with(|state| state.set_tool_permission_context(next))
                    }
                }),
            );
            let block = ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_stream_hook_deny".into()),
                name: "Read".into(),
                input: json!({"file_path": "/tmp/stream-hook-denied"}),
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
            assert!(
                completion
                    .results
                    .iter()
                    .all(|update| !update.blocked_on_permission),
                "the hook resolved the ask without opening a dialog"
            );
            assert!(
                dialog_queue.lock().unwrap().is_empty(),
                "the hook's decision takes its row off the queue"
            );
            let result = completion
                .results
                .iter()
                .filter_map(|update| update.tool_result.as_ref())
                .flat_map(|message| &message.content)
                .find_map(|content| match content {
                    UserContent::ToolResult(block) => Some(block),
                    _ => None,
                })
                .expect("the real worker must emit a model tool_result");
            let expected = reason
                .filter(|reason| !reason.is_empty())
                .unwrap_or("Permission denied by hook");
            assert_eq!(result.content, expected);
            assert!(result.is_error);
            assert!(
                !context.abort_controller.is_aborted(),
                "system deny is not dialog cancelAndAbort"
            );
        }
    }

    /// CC hooks.ts:2862-2866 supplies each completion's reason with the sticky
    /// behavior; toolHooks.ts:535-556 replaces the whole decision on each yield.
    #[tokio::test]
    async fn streaming_pre_tool_hook_aggregated_deny_model_result_matches_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(Some(
            r#"{"allowManagedHooksOnly":true}"#,
        ));
        let _registered = RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks());
        for later_reason in [None, Some("late allow explanation")] {
            let (sender, receiver) = async_channel::bounded::<()>(1);
            let deny = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(move |_, _| {
                    let sender = sender.clone();
                    Box::pin(async move {
                        sender.send(()).await.unwrap();
                        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                            "permissionDecision": "deny", "permissionDecisionReason": "first deny"}})
                    })
                }),
                timeout: Some(3),
            });
            let allow = RegisteredHook::Callback(HookCallback {
                callback: Arc::new(move |_, _| {
                    let receiver = receiver.clone();
                    Box::pin(async move {
                        // Only the deny's start releases this one; an executor
                        // that ran them one by one leaves the test to the
                        // harness timeout.
                        eprintln!("hook handshake: waiting for the denying hook to start");
                        receiver.recv().await.unwrap();
                        let mut output = json!({"hookSpecificOutput": {
                            "hookEventName": "PreToolUse", "permissionDecision": "allow"
                        }});
                        if let Some(reason) = later_reason {
                            output["hookSpecificOutput"]["permissionDecisionReason"] =
                                json!(reason);
                        }
                        output
                    })
                }),
                timeout: Some(3),
            });
            crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([(
                "PreToolUse".into(),
                vec![RegisteredHookMatcher {
                    matcher: Some("Read".into()),
                    hooks: vec![allow, deny],
                    ..Default::default()
                }],
            )]));
            let mut permission_context = crate::tool::ToolPermissionContext::default();
            permission_context.always_allow_rules.insert(
                PermissionRuleSource::Session,
                vec![PermissionRuleValue::new("Read", None)],
            );
            let mut context = ToolUseContext::with_permission_context(permission_context);
            context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
            let block = ToolUseBlock {
                id: crate::types::ids::ToolUseId("toolu_stream_pre_deny".into()),
                name: "Read".into(),
                input: json!({"file_path": "/tmp/stream-pre-hook-denied"}),
            };
            let assistant = AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![AssistantContent::ToolUse(block.clone())],
                model: None,
                stop_reason: None,
                usage: None,
            };
            let gate = run_tool_use(&block, &assistant, &context, &mut Vec::new());
            // Typed runToolUse defers permission resolution until after hooks
            // (toolExecution.ts:921; this port's gate passes evaluate=false).
            // Its blocked flag is pending resolution, not an Ask decision.
            assert!(
                gate.blocked_on_permission,
                "typed gate defers the final permission decision"
            );
            let request = gate.request.expect("parsed deferred request");
            assert_eq!(request.message, "");
            // CC toolHooks.ts:416-436: without a hook decision the canonical
            // canUseTool path resolves this same input. Prove the fixture's
            // initial Allow instead of inferring it from the deferred flag.
            let baseline =
                crate::services::tools::tool_execution::apply_required_can_use_tool_after_hooks(
                    request,
                    &context,
                    Some(&assistant),
                    None,
                    false,
                )
                .await
                .expect("permission baseline must not reject");
            assert_eq!(
                baseline.response.choice,
                crate::types::permissions::PermissionPromptChoice::AllowOnce
            );
            assert_eq!(baseline.request.message, "");
            let completion = execute_tool_worker(
                block,
                assistant,
                context.clone(),
                context.abort_controller.clone(),
            )
            .await;
            assert!(
                completion
                    .results
                    .iter()
                    .all(|update| !update.blocked_on_permission)
            );
            let result = completion
                .results
                .iter()
                .filter_map(|update| update.tool_result.as_ref())
                .flat_map(|message| &message.content)
                .find_map(|content| match content {
                    UserContent::ToolResult(block) => Some(block),
                    _ => None,
                })
                .expect("real worker denied model result");
            assert_eq!(
                result.content,
                later_reason.unwrap_or("Hook PreToolUse:Read denied this tool")
            );
            assert!(result.is_error);
            assert!(
                !context.abort_controller.is_aborted(),
                "denied hook must not abort as a user rejection"
            );
            assert!(
                completion
                    .results
                    .iter()
                    .all(|update| !update.new_context.abort_controller.is_aborted())
            );
        }
    }
    #[tokio::test]
    async fn streaming_hook_ask_final_callback_deny_matches_official_no_second_prompt() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(Some(
            r#"{"allowManagedHooksOnly":true}"#,
        ));
        let _registered = RegisteredHooksGuard(crate::bootstrap::state::get_registered_hooks());
        let prompt_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let prompt_counter = prompt_calls.clone();
        crate::bootstrap::state::replace_registered_hooks(std::collections::HashMap::from([
            (
                "PreToolUse".into(),
                vec![RegisteredHookMatcher {
                    matcher: Some("Read".into()),
                    hooks: vec![RegisteredHook::Callback(HookCallback {
                        callback: Arc::new(|_, _| {
                            Box::pin(async {
                                json!({"hookSpecificOutput":{
                        "hookEventName":"PreToolUse", "permissionDecision":"ask", "permissionDecisionReason":"review"}})
                            })
                        }),
                        timeout: Some(3),
                    })],
                    ..Default::default()
                }],
            ),
            (
                "PermissionRequest".into(),
                vec![RegisteredHookMatcher {
                    matcher: Some("Read".into()),
                    hooks: vec![RegisteredHook::Callback(HookCallback {
                        callback: Arc::new(move |_, _| {
                            let counter = prompt_counter.clone();
                            Box::pin(async move {
                                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                json!({})
                            })
                        }),
                        timeout: Some(3),
                    })],
                    ..Default::default()
                }],
            ),
        ]));
        let mut context = ToolUseContext::default();
        context.tools = vec![crate::tools::file_read_tool::file_read_tool_schema()];
        context.can_use_tool = crate::tool::CanUseToolCallback::new(|_, _, _, _, _, forced| {
            assert!(matches!(
                forced,
                Some(crate::types::permissions::PermissionDecision::Ask { .. })
            ));
            crate::types::permissions::PermissionDecision::Deny {
                message: "final callback deny".into(),
                decision_reason: crate::types::permissions::PermissionDecisionReason::Other {
                    reason: "final policy".into(),
                },
                tool_use_id: None,
            }
        });
        let block = ToolUseBlock {
            id: crate::types::ids::ToolUseId("toolu-hook-ask-final-deny".into()),
            name: "Read".into(),
            input: json!({"file_path":"/tmp/never-read-permission-test"}),
        };
        let assistant = AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![AssistantContent::ToolUse(block.clone())],
            model: None,
            stop_reason: None,
            usage: None,
        };
        let query_abort = context.abort_controller.clone();
        let completion = execute_tool_worker(block, assistant, context, query_abort).await;
        assert_eq!(prompt_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(
            completion
                .results
                .iter()
                .all(|update| !update.blocked_on_permission)
        );
        assert!(completion.results.iter().filter_map(|update|update.tool_result.as_ref())
            .flat_map(|message|&message.content).any(|content|matches!(content,
                UserContent::ToolResult(result) if result.is_error && result.content=="final callback deny")));
    }
}
