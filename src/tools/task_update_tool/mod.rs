//! Port of official `TaskUpdateTool/TaskUpdateTool.ts`.
//! The official tool uses `renderToolUseMessage() -> null`; mutations are
//! persisted through the TodoV2 disk store and failures remain model-visible.

pub mod prompt;
pub mod ui;

/// Maps to: CC `TaskUpdateTool.ts:33-66` `inputSchema`.
///
/// `status` widens the shared `TaskStatusSchema()` (`utils/tasks.rs`) with
/// `.or(z.literal('deleted'))` — a union, so it projects `anyOf`, not a single
/// four-member enum.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod as zod;
        let task_update_status_schema = zod::union(vec![
            crate::utils::tasks::task_status_schema().clone(),
            zod::literal(serde_json::json!("deleted")),
        ]);
        zod::strict_object(vec![
            (
                "taskId",
                zod::string().describe("The ID of the task to update"),
            ),
            (
                "subject",
                zod::string().optional().describe("New subject for the task"),
            ),
            (
                "description",
                zod::string()
                    .optional()
                    .describe("New description for the task"),
            ),
            (
                "activeForm",
                zod::string().optional().describe(
                    "Present continuous form shown in spinner when in_progress (e.g., \"Running tests\")",
                ),
            ),
            (
                "status",
                task_update_status_schema
                    .optional()
                    .describe("New status for the task"),
            ),
            (
                "addBlocks",
                zod::array(zod::string())
                    .optional()
                    .describe("Task IDs that this task blocks"),
            ),
            (
                "addBlockedBy",
                zod::array(zod::string())
                    .optional()
                    .describe("Task IDs that block this task"),
            ),
            (
                "owner",
                zod::string().optional().describe("New owner for the task"),
            ),
            (
                "metadata",
                zod::record(zod::any()).optional().describe(
                    "Metadata keys to merge into the task. Set a key to null to delete it.",
                ),
            ),
        ])
    })
}

/// Maps to: CC `TaskUpdateTool` metadata.
pub fn task_update_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: prompt::TASK_UPDATE_TOOL_NAME.to_string(),
        description: prompt::PROMPT.to_string(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// CC `tools/TaskUpdateTool/TaskUpdateTool.ts` `statusChange` output (:75-80).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskUpdateStatusChange {
    pub(crate) from: String,
    pub(crate) to: String,
}

/// CC `tools/TaskUpdateTool/TaskUpdateTool.ts` outputSchema (:69-83).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskUpdateOutput {
    pub(crate) success: bool,
    pub(crate) task_id: String,
    pub(crate) updated_fields: Vec<String>,
    pub(crate) error: Option<String>,
    pub(crate) status_change: Option<TaskUpdateStatusChange>,
    pub(crate) verification_nudge_needed: Option<bool>,
}

/// Update a task record on disk (TodoV2).
/// Maps to: CC `tools/TaskUpdateTool/TaskUpdateTool.ts` `call` (:123), which
/// delegates to `utils/tasks.ts` `updateTask` (:370) / `blockTask` / `deleteTask`.
fn task_id_of(input: &serde_json::Value) -> String {
    // CC destructures only `taskId` — the strict schema admits no alias.
    input
        .get("taskId")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string()
}

/// Runs TaskCompleted hooks when this update is the one that completes a task.
///
/// Maps to: CC `TaskUpdateTool.ts:231-265`. The guard is CC's exactly: the
/// requested status must be `completed` AND differ from what is stored, so
/// re-asserting an already-completed status fires nothing.
///
/// `Ok(Err(..))` is the joined blocking feedback, answered with
/// `success: false`. `Err` is the rejection a hook batch that throws leaves
/// the call with: the `for await` has no catch, so the call fails with it
/// before the block check, as a tool error.
async fn run_task_completed_hooks(
    input: &serde_json::Value,
    context: Option<&crate::tool::ToolUseContext>,
) -> Result<Result<(), String>, String> {
    // CC `TaskUpdateTool.ts:235-245` passes `context` as
    // `executeTaskCompletedHooks`' ninth argument, so `executeHooks` keys the
    // config on `toolUseContext.agentId ?? getSessionId()`
    // (`utils/hooks.ts:2003`) and `getHooksConfig` merges that session's own
    // hooks (`:1541-1563`). Same gap and same gate as TaskCreate.
    let session_id = context
        .and_then(|context| context.agent_id.clone())
        .unwrap_or_else(crate::bootstrap::state::get_session_id);
    let config = crate::services::hooks::load_hooks_config_with_session_hooks(&session_id);
    run_task_completed_hooks_with_config(&config, input, context).await
}

/// Config-injecting half, mirroring `handle_stop_hooks_with_config`.
async fn run_task_completed_hooks_with_config(
    config: &crate::services::hooks::RegisteredHooks,
    input: &serde_json::Value,
    context: Option<&crate::tool::ToolUseContext>,
) -> Result<Result<(), String>, String> {
    let Some("completed") = input.get("status").and_then(|value| value.as_str()) else {
        return Ok(Ok(()));
    };
    let list_id = crate::utils::tasks::get_task_list_id();
    let task_id = task_id_of(input);
    let Some(existing) = crate::utils::tasks::get_task(&list_id, &task_id) else {
        // CC reaches its hook block only after `existingTask` resolved; a
        // missing task falls through to `task_update_output`'s "Task not
        // found".
        return Ok(Ok(()));
    };
    if existing.status == "completed" {
        return Ok(Ok(()));
    }

    let results = crate::services::hooks::task::execute_task_completed_hooks(
        config,
        &task_id,
        &existing.subject,
        Some(existing.description.as_str()),
        crate::utils::teammate::get_agent_name().as_deref(),
        crate::utils::teammate::get_team_name(None).as_deref(),
        Vec::new(),
        // CC `context?.abortController?.signal` (`:242`).
        context.map(|context| &context.abort_controller),
        context,
    )
    .await;
    if let Some(thrown) = results.thrown {
        return Err(thrown);
    }
    let blocking: Vec<String> = results
        .iter()
        .filter_map(|result| result.blocking_error.as_ref())
        .map(crate::services::hooks::task::get_task_completed_hook_message)
        .collect();
    if blocking.is_empty() {
        Ok(Ok(()))
    } else {
        Ok(Err(blocking.join("\n")))
    }
}

/// The update `TaskUpdateTool.call` makes after its hooks (CC
/// `TaskUpdateTool.ts:145-361`). `Err` is a task that could not be locked or
/// written, which CC's `updateTask`/`blockTask` throw (`utils/tasks.ts:354-391`).
pub(crate) fn task_update_output(input: &serde_json::Value) -> Result<TaskUpdateOutput, String> {
    use crate::utils::tasks::{
        TaskUpdatePatch, block_task, delete_task, get_task, get_task_list_id, update_task,
    };

    let task_id = task_id_of(input);
    let list_id = get_task_list_id();
    let Some(existing) = get_task(&list_id, &task_id) else {
        return Ok(TaskUpdateOutput {
            success: false,
            task_id,
            updated_fields: Vec::new(),
            error: Some("Task not found".to_string()),
            status_change: None,
            verification_nudge_needed: None,
        });
    };

    let mut updated_fields = Vec::new();
    let mut patch = TaskUpdatePatch::default();
    let mut status_change = None;

    if let Some(subject) = input.get("subject").and_then(|value| value.as_str()) {
        if subject != existing.subject {
            patch.subject = Some(subject.to_string());
            updated_fields.push("subject".to_string());
        }
    }
    if let Some(description) = input.get("description").and_then(|value| value.as_str()) {
        if description != existing.description {
            patch.description = Some(description.to_string());
            updated_fields.push("description".to_string());
        }
    }
    // CC compares and assigns verbatim (:177-180) — no trimming, no
    // empty-string collapse.
    if let Some(active_form) = input.get("activeForm").and_then(|value| value.as_str()) {
        if existing.active_form.as_deref() != Some(active_form) {
            patch.active_form = Some(active_form.to_string());
            updated_fields.push("activeForm".to_string());
        }
    }
    let owner_given = input.get("owner").and_then(|value| value.as_str());
    if let Some(owner) = owner_given {
        if existing.owner.as_deref() != Some(owner) {
            patch.owner = Some(Some(owner.to_string()));
            updated_fields.push("owner".to_string());
        }
    }
    // Maps to: CC `TaskUpdateTool.ts:185-199` — when a teammate marks a task
    // in_progress without naming an owner and the task has none, the agent's
    // own name is auto-assigned so the task list can attribute activity.
    if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled()
        && input.get("status").and_then(|value| value.as_str()) == Some("in_progress")
        && owner_given.is_none()
        && existing.owner.as_deref().is_none_or(str::is_empty)
    {
        if let Some(agent_name) = crate::utils::teammate::get_agent_name() {
            patch.owner = Some(Some(agent_name));
            updated_fields.push("owner".to_string());
        }
    }
    // CC processes metadata (:200-211) BEFORE status (:212-270) — the order
    // is observable in `updatedFields`. The zod strict schema only admits an
    // object here, so there is no null-clears-all branch.
    if let Some(meta) = input.get("metadata").and_then(|value| value.as_object()) {
        let mut merged = existing.metadata.clone().unwrap_or_default();
        for (key, value) in meta {
            if value.is_null() {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
        patch.metadata = Some(Some(merged));
        updated_fields.push("metadata".to_string());
    }
    if let Some(status) = input.get("status").and_then(|value| value.as_str()) {
        if status == "deleted" {
            let from = existing.status.clone();
            // CC `:216-224`: no fields and no status change.
            if !delete_task(&list_id, &task_id) {
                return Ok(TaskUpdateOutput {
                    success: false,
                    task_id,
                    updated_fields: Vec::new(),
                    error: Some("Failed to delete task".to_string()),
                    status_change: None,
                    verification_nudge_needed: None,
                });
            }
            return Ok(TaskUpdateOutput {
                success: true,
                task_id,
                updated_fields: vec!["deleted".to_string()],
                error: None,
                status_change: Some(TaskUpdateStatusChange {
                    from,
                    to: "deleted".to_string(),
                }),
                verification_nudge_needed: None,
            });
        } else if status != existing.status {
            let from = existing.status.clone();
            patch.status = Some(status.to_string());
            updated_fields.push("status".to_string());
            status_change = Some(TaskUpdateStatusChange {
                from,
                to: status.to_string(),
            });
        }
    }

    let owner_update = patch.owner.clone().flatten();
    if patch.subject.is_some()
        || patch.description.is_some()
        || patch.active_form.is_some()
        || patch.owner.is_some()
        || patch.status.is_some()
        || patch.metadata.is_some()
    {
        // CC `:273` awaits `updateTask` and ignores its result: a task gone
        // since the read above (`null`) changes nothing, a failed write
        // throws.
        update_task(&list_id, &task_id, patch).map_err(|error| error.to_string())?;
    }

    // Maps to: CC `TaskUpdateTool.ts:276-298` — an ownership change notifies
    // the new owner's mailbox with a `task_assignment` message; CC passes
    // `taskListId` as the mailbox team argument. `updates.owner &&` skips an
    // empty owner. CC awaits the write, and `writeToMailbox` throws only when
    // the inbox directory cannot be made (`teammateMailbox.ts:71-77`, `:139`).
    // Cometix-specific deviation: every mailbox failure comes back as one
    // error here (see `write_to_mailbox`), so none can be told apart to throw;
    // the update stands whatever the notification did.
    if let Some(new_owner) = owner_update.as_deref().filter(|owner| !owner.is_empty()) {
        if crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
            let sender_name =
                crate::utils::teammate::get_agent_name().unwrap_or_else(|| "team-lead".to_string());
            let sender_color = crate::utils::teammate::get_teammate_color();
            let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let assignment_message = serde_json::json!({
                "type": "task_assignment",
                "taskId": task_id,
                "subject": existing.subject,
                "description": existing.description,
                "assignedBy": sender_name,
                "timestamp": timestamp,
            })
            .to_string();
            let _ = crate::utils::teammate_mailbox::write_to_mailbox(
                new_owner,
                crate::utils::teammate_mailbox::TeammateMessageInput {
                    from: sender_name,
                    text: assignment_message,
                    timestamp,
                    color: sender_color,
                    summary: None,
                },
                Some(&list_id),
            );
        }
    }

    // Maps to: CC `TaskUpdateTool.ts:300-311` — only ids not already in
    // `blocks` are linked, and `updatedFields` gains 'blocks' only when at
    // least one new link was made.
    if let Some(add_blocks) = input.get("addBlocks").and_then(|value| value.as_array()) {
        let new_blocks = add_blocks
            .iter()
            .filter_map(|value| value.as_str())
            .filter(|id| !existing.blocks.iter().any(|existing_id| existing_id == id))
            .collect::<Vec<_>>();
        // CC `:306` ignores `blockTask`'s `false` (a task that does not
        // exist); a failed write throws.
        for block in &new_blocks {
            block_task(&list_id, &task_id, block).map_err(|error| error.to_string())?;
        }
        if !new_blocks.is_empty() {
            updated_fields.push("blocks".to_string());
        }
    }
    // Maps to: CC `TaskUpdateTool.ts:313-324` — reverse link: the blocker
    // blocks this task; same already-present filter and updatedFields rule.
    if let Some(add_blocked_by) = input.get("addBlockedBy").and_then(|value| value.as_array()) {
        let new_blocked_by = add_blocked_by
            .iter()
            .filter_map(|value| value.as_str())
            .filter(|id| {
                !existing
                    .blocked_by
                    .iter()
                    .any(|existing_id| existing_id == id)
            })
            .collect::<Vec<_>>();
        // CC `:319`, as above.
        for blocker in &new_blocked_by {
            block_task(&list_id, blocker, &task_id).map_err(|error| error.to_string())?;
        }
        if !new_blocked_by.is_empty() {
            updated_fields.push("blockedBy".to_string());
        }
    }

    // CC `TaskUpdateTool.ts:326-349` computes the structural verification
    // nudge here, but only behind `feature('VERIFICATION_AGENT')` AND the
    // `tengu_hive_evidence` GrowthBook flag (both modeled off in
    // `utils/feature_flags.rs`), on the main thread (`!context.agentId`),
    // when this update set `status: completed`. With the gate off the branch
    // is unreachable — but CC initializes `let verificationNudgeNeeded =
    // false` OUTSIDE the gate (:333) and always writes it into this success
    // data (:360), so the persisted toolUseResult carries the key with
    // `false` on the non-delete success path (delete/failure paths omit it).
    Ok(TaskUpdateOutput {
        success: true,
        task_id,
        updated_fields,
        error: None,
        status_change,
        verification_nudge_needed: Some(false),
    })
}

fn task_update_view(output: &TaskUpdateOutput) -> ui::TaskUpdateResultView {
    ui::TaskUpdateResultView {
        success: output.success,
        task_id: output.task_id.clone(),
        updated_fields: output.updated_fields.clone(),
        error: output.error.clone(),
        status_to: output
            .status_change
            .as_ref()
            .map(|change| change.to.clone()),
        // Maps to: CC `TaskUpdateTool.ts:386-394` — the "call TaskList now"
        // reminder appends when a teammate (getAgentId()) completes a task
        // under agent swarms.
        teammate_completion_nudge: crate::utils::teammate::get_agent_id().is_some()
            && crate::utils::agent_swarms_enabled::is_agent_swarms_enabled(),
        verification_nudge_needed: output.verification_nudge_needed.unwrap_or(false),
    }
}

/// Behavioral half of CC `TaskUpdateTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct TaskUpdateTool;

impl crate::tool::ToolCall for TaskUpdateTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "TaskUpdate"
    }

    /// Maps to: CC `TaskUpdateTool.ts:95-97` `async prompt() { return PROMPT }`
    /// — same source the wire schema renders eagerly.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::PROMPT.to_string()
    }

    /// Maps to: CC `TaskUpdateTool.ts:108-110` `isEnabled()`.
    fn is_enabled(&self) -> bool {
        crate::utils::tasks::is_todo_v2_enabled()
    }

    /// Maps to: CC `TaskUpdateTool.isConcurrencySafe(...)`.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `TaskUpdateTool.ts:90` `searchHint`.
    fn search_hint(&self) -> Option<&'static str> {
        Some("update a task")
    }

    /// Maps to: CC `TaskUpdateTool.ts:107` `shouldDefer: true`.
    fn should_defer(&self) -> bool {
        true
    }

    /// Maps to: CC `TaskUpdateTool.ts:114-119` `toAutoClassifierInput` —
    /// taskId plus status and subject when present, space-joined.
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        let mut parts = vec![
            args.get("taskId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ];
        if let Some(status) = args.get("status").and_then(serde_json::Value::as_str) {
            parts.push(status.to_string());
        }
        if let Some(subject) = args.get("subject").and_then(serde_json::Value::as_str) {
            parts.push(subject.to_string());
        }
        parts.join(" ")
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            let _ = request;
            // Maps to: CC `TaskUpdateTool.ts:139-143` — the tasks panel
            // auto-expands at the very top of call(), before the existence
            // check, unless it already is expanded, through `context.setAppState`
            // (a no-op for an async subagent).
            context.set_app_state_decided(|prev| {
                if prev.expanded_view == crate::state::app_state_store::ExpandedView::Tasks {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                next.expanded_view = crate::state::app_state_store::ExpandedView::Tasks;
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
            // Maps to: CC `TaskUpdateTool.ts:231-265` — TaskCompleted hooks run
            // BEFORE the write, and a blocking one returns `success: false`
            // with no `updatedFields` instead of persisting anything. Note the
            // contrast with TaskCreate, which writes first and rolls back:
            // there the hook needs the task id, here nothing exists to undo.
            // CC returns from the whole function, so a block also drops the
            // other field updates in the same call. A batch that throws
            // rejects the call instead: a tool error, nothing written.
            match run_task_completed_hooks(args, Some(context)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    return crate::tool::ToolResult {
                        data: crate::tool::ToolOutput::TaskUpdate(TaskUpdateOutput {
                            success: false,
                            task_id: task_id_of(args),
                            updated_fields: Vec::new(),
                            error: Some(error),
                            status_change: None,
                            verification_nudge_needed: None,
                        }),
                        new_messages: Vec::new(),
                    };
                }
                // toolExecution's catch answers it with `formatError(error)`
                // (`toolExecution.ts:1691`).
                Err(thrown) => {
                    return crate::tool::ToolResult {
                        data: crate::tool::ToolOutput::Composed {
                            content: crate::utils::tool_errors::format_error(&anyhow::anyhow!(
                                thrown
                            )),
                            status: crate::types::message::ToolResultStatus::Error,
                        },
                        new_messages: Vec::new(),
                    };
                }
            }
            crate::tool::ToolResult {
                data: match task_update_output(args) {
                    Ok(output) => crate::tool::ToolOutput::TaskUpdate(output),
                    Err(error) => crate::tool::ToolOutput::Composed {
                        content: error,
                        status: crate::types::message::ToolResultStatus::Error,
                    },
                },
                new_messages: Vec::new(),
            }
        })
    }

    /// Maps to: CC `tools/TaskUpdateTool/TaskUpdateTool.ts`
    /// `mapToolResultToToolResultBlockParam` (:364-405).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            // CC returns the failure copy as a NON-error tool_result
            // (:373-381): "Return as non-error so it doesn't trigger sibling
            // tool cancellation in StreamingToolExecutor. 'Task not found' is
            // a benign condition… that the model can handle."
            crate::tool::ToolOutput::TaskUpdate(output) => (
                ui::map_tool_result_content(&task_update_view(output)),
                crate::types::message::ToolResultStatus::Success,
            ),
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>TaskUpdate returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording this tool's `Output` (the `call()` data) as the
    /// message's `toolUseResult` — camelCase keys; optional fields omitted
    /// when the CC construction leaves them `undefined`.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::TaskUpdate(output) => {
                let mut map = serde_json::Map::new();
                map.insert("success".to_string(), output.success.into());
                map.insert("taskId".to_string(), output.task_id.clone().into());
                map.insert(
                    "updatedFields".to_string(),
                    serde_json::Value::from(output.updated_fields.clone()),
                );
                if let Some(error) = output.error.as_ref() {
                    map.insert("error".to_string(), error.clone().into());
                }
                if let Some(change) = output.status_change.as_ref() {
                    map.insert(
                        "statusChange".to_string(),
                        serde_json::json!({ "from": change.from, "to": change.to }),
                    );
                }
                if let Some(nudge) = output.verification_nudge_needed {
                    map.insert("verificationNudgeNeeded".to_string(), nudge.into());
                }
                Some(serde_json::Value::Object(map))
            }
            // The error `call()` threw, as toolExecution's catch records it
            // (`toolExecution.ts:1726`).
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
            } => Some(serde_json::Value::String(format!("Error: {content}"))),
            _ => None,
        }
    }

    // CC `TaskUpdateTool` defines no `renderToolResultMessage` — the render
    // layer hides success rows by name (`success_tool_result_is_nonvisual`);
    // failed updates keep the generic error rendering.
}

#[cfg(test)]
mod tests {
    use crate::utils::test_env::TEST_ENV_LOCK;

    fn seed_task(status: &str) {
        let mut tasks = crate::utils::tasks::TASK_TOOL_STORE.lock().unwrap();
        tasks.clear();
        tasks.push(crate::utils::tasks::TaskRecord {
            id: "4".to_string(),
            subject: "Run tests".to_string(),
            description: "Run regression tests".to_string(),
            active_form: None,
            status: status.to_string(),
            owner: None,
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        });
    }

    /// Maps to: CC `TaskUpdateTool.ts:235-245` — the ninth argument to
    /// `executeTaskCompletedHooks` is `context`, so `executeHooks` keys the
    /// config on `toolUseContext.agentId ?? getSessionId()`
    /// (`utils/hooks.ts:2003`) and `getHooksConfig` merges that session's own
    /// hooks (`:1541-1563`).
    ///
    /// Old shape: `load_hooks_config()` alone, which owns settings + registered
    /// hooks only — a TaskCompleted hook registered at runtime by an agent's
    /// frontmatter or a skill never ran, so `run_task_completed_hooks` returned
    /// `Ok(())` and the task completed unblocked. A silent pass, not a hang.
    #[tokio::test]
    async fn session_registered_task_completed_hook_runs_for_the_calling_agent() {
        use crate::services::hooks::{BashCommandHook, HookCommand, HookEvent};
        use crate::utils::hooks::session_hooks;

        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-session-hook");
        seed_task("pending");

        session_hooks::clear_all_session_hooks();
        session_hooks::add_session_hook(
            "agent-task-update",
            HookEvent::TaskCompleted,
            "",
            HookCommand::Command(BashCommandHook {
                command: r#"printf '%s' '{"decision":"block","reason":"verify first"}'"#
                    .to_string(),
                shell: None,
                timeout: Some(5.0),
                condition: None,
                status_message: None,
                once: None,
                is_async: None,
                async_rewake: None,
            }),
        );

        let agent = |id: &str| crate::tool::ToolUseContext {
            agent_id: Some(id.to_string()),
            ..Default::default()
        };
        let blocked = super::run_task_completed_hooks(
            &serde_json::json!({"taskId": "4", "status": "completed"}),
            Some(&agent("agent-task-update")),
        )
        .await;
        let other_agent = super::run_task_completed_hooks(
            &serde_json::json!({"taskId": "4", "status": "completed"}),
            Some(&agent("some-other-agent")),
        )
        .await;
        session_hooks::clear_all_session_hooks();

        assert_eq!(
            blocked,
            Ok(Err("TaskCompleted hook feedback:\nverify first".to_string()))
        );
        assert!(
            other_agent == Ok(Ok(())),
            "CC scopes session hooks by id (hooks.ts:1542); another agent must not inherit them"
        );
    }

    fn update_request(args: &serde_json::Value) -> crate::types::permissions::PermissionRequest {
        crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-task-update-hooks",
            "toolu_task_update_hooks",
            "TaskUpdate",
            "4 completed",
            args.clone(),
            crate::types::permissions::PermissionMode::Default,
        )
    }

    fn stored_task() -> crate::utils::tasks::TaskRecord {
        crate::utils::tasks::get_task(&crate::utils::tasks::get_task_list_id(), "4")
            .expect("the seeded task")
    }

    /// CC `TaskUpdateTool.ts:231-265` over `hooks.ts:2648-2662`: a
    /// TaskCompleted hook that exits 2 makes the call return `success: false`
    /// with its feedback as the error and no `updatedFields`, before anything
    /// is written — the other fields of the same call included. The result is
    /// not an error row (`:373-381`).
    #[tokio::test]
    async fn an_exit_two_task_completed_hook_answers_success_false_like_official() {
        use crate::services::hooks::{BashCommandHook, HookCommand, HookEvent};
        use crate::tool::ToolCall;
        use crate::utils::hooks::session_hooks;

        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-exit-two");
        seed_task("pending");
        let command = "echo no >&2; exit 2";
        session_hooks::clear_all_session_hooks();
        session_hooks::add_session_hook(
            "agent-task-update-exit-two",
            HookEvent::TaskCompleted,
            "",
            HookCommand::Command(BashCommandHook {
                command: command.to_string(),
                shell: None,
                timeout: Some(30.0),
                condition: None,
                status_message: None,
                once: None,
                is_async: None,
                async_rewake: None,
            }),
        );
        let mut context = crate::tool::ToolUseContext::default();
        context.agent_id = Some("agent-task-update-exit-two".to_string());
        let args = serde_json::json!({
            "taskId": "4",
            "status": "completed",
            "subject": "Renamed"
        });

        let result = super::TaskUpdateTool
            .call(&args, &update_request(&args), &context, None, None, None)
            .await;
        session_hooks::clear_all_session_hooks();

        let crate::tool::ToolOutput::TaskUpdate(output) = &result.data else {
            panic!("a blocking hook answers with the tool's output, not an error");
        };
        let feedback = format!("TaskCompleted hook feedback:\n[{command}]: no\n");
        assert!(!output.success);
        assert_eq!(output.error.as_deref(), Some(feedback.as_str()));
        assert!(output.updated_fields.is_empty());
        assert_eq!(
            super::TaskUpdateTool.map_tool_result_to_tool_result_block_param(
                &result.data,
                "toolu_task_update_hooks"
            ),
            (feedback, crate::types::message::ToolResultStatus::Success)
        );
        let stored = stored_task();
        assert_eq!(
            (stored.status.as_str(), stored.subject.as_str()),
            ("pending", "Run tests"),
            "a blocked completion writes nothing"
        );
    }

    /// CC `TaskUpdateTool.ts:235-251`: the `for await` over the TaskCompleted
    /// hooks has no catch, so a batch that throws — an SDK callback answering
    /// another event's name (`hooks.ts:582-590`) — rejects the call with the
    /// task unchanged. toolExecution's catch answers with the bare
    /// `formatError` text, records `Error: …` and runs PostToolUseFailure
    /// (`toolExecution.ts:1691-1726`).
    #[tokio::test]
    async fn a_task_completed_batch_that_throws_fails_the_call_and_leaves_the_task_like_official() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-throws");
        seed_task("pending");
        let scratch = std::env::temp_dir().join(format!(
            "cometix-task-update-throws-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        let marker = scratch.join("post-tool-use-failure-ran");
        let callback = crate::schemas::hooks::RegisteredHook::Callback(
            crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(|_input: serde_json::Value, _tool_use_id| {
                    Box::pin(async {
                        serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse" } })
                    })
                }),
                timeout: Some(5),
                internal: false,
            },
        );
        crate::bootstrap::state::clear_registered_hooks();
        crate::bootstrap::state::register_hook_callbacks(std::collections::HashMap::from([(
            "TaskCompleted".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![callback],
                ..Default::default()
            }],
        )]));
        let config: crate::services::hooks::HooksConfig =
            serde_json::from_value(serde_json::json!({
                "PostToolUseFailure": [{
                    "matcher": "TaskUpdate",
                    "hooks": [{ "type": "command", "command": format!("touch '{}'", marker.display()), "timeout": 5 }]
                }]
            }))
            .unwrap();
        let args = serde_json::json!({ "taskId": "4", "status": "completed" });

        let result =
            crate::services::tools::tool_execution::check_permissions_and_call_tool_with_config(
                &update_request(&args),
                crate::types::permissions::PermissionPromptChoice::AllowOnce,
                &crate::tool::ToolUseContext::default(),
                None,
                &crate::services::hooks::test_support::registered_config(&config),
                Vec::new(),
            )
            .await;
        crate::bootstrap::state::clear_registered_hooks();

        let message = result.message.expect("the call answers its tool use");
        let block = match &message.kind {
            crate::types::message::RenderableMessageKind::User { message } => {
                match message.first_content_block() {
                    Some(crate::types::message::UserContent::ToolResult(block)) => block.clone(),
                    other => panic!("expected a tool_result, got {other:?}"),
                }
            }
            other => panic!("expected a user tool_result row, got {other:?}"),
        };
        let expected = "Hook returned incorrect event name: expected 'TaskCompleted' but got \
                        'PostToolUse'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \
                        \"hookEventName\": \"PostToolUse\"\n  }\n}";
        assert_eq!(block.content, expected);
        assert!(block.is_error);
        assert_eq!(
            block.tool_use_result,
            Some(serde_json::Value::String(format!("Error: {expected}")))
        );
        assert!(
            marker.exists(),
            "PostToolUseFailure runs for a call that threw"
        );
        assert_eq!(stored_task().status, "pending", "a throw writes nothing");
        let _ = std::fs::remove_dir_all(&scratch);
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use crate::tool::ToolCall;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// Sets a path's mode and puts the old one back on drop, so the temp
    /// root stays removable.
    #[cfg(unix)]
    struct ModeGuard(std::path::PathBuf, u32);

    #[cfg(unix)]
    impl ModeGuard {
        fn set(path: &std::path::Path, mode: u32) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let old = std::fs::metadata(path).unwrap().permissions().mode();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
            Self(path.to_path_buf(), old)
        }
    }

    #[cfg(unix)]
    impl Drop for ModeGuard {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
        }
    }

    fn seed(id: &str, owner: Option<&str>) {
        let mut tasks = crate::utils::tasks::TASK_TOOL_STORE.lock().unwrap();
        tasks.push(crate::utils::tasks::TaskRecord {
            id: id.to_string(),
            subject: "Run tests".to_string(),
            description: "Run regression tests".to_string(),
            active_form: None,
            status: "pending".to_string(),
            owner: owner.map(str::to_string),
            blocks: Vec::new(),
            blocked_by: Vec::new(),
            metadata: None,
        });
    }

    fn request(args: &serde_json::Value) -> crate::types::permissions::PermissionRequest {
        crate::utils::permissions::permissions::mock_permission_request_with_input(
            "perm-task-update-tp-e",
            "toolu_task_update_tp_e",
            "TaskUpdate",
            "4",
            args.clone(),
            crate::types::permissions::PermissionMode::Default,
        )
    }

    /// CC `TaskUpdateTool.ts:273` awaits `updateTask`, whose `writeFile`
    /// throws Node's own error (`utils/tasks.ts:354-368`); toolExecution's
    /// catch answers with it bare, records `Error: …` and runs
    /// PostToolUseFailure (`toolExecution.ts:1691-1726`). The directory stays
    /// writable, so that the task's lock is had.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_task_file_that_cannot_be_written_fails_the_update_with_nodes_error_like_official() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-read-only");
        seed("4", None);
        let list_id = crate::utils::tasks::get_task_list_id();
        let path = crate::utils::tasks::get_task_path(&list_id, "4");
        let _file_mode = ModeGuard::set(&path, 0o444);
        let scratch = std::env::temp_dir().join(format!(
            "cometix-task-update-eacces-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&scratch).unwrap();
        let marker = scratch.join("post-tool-use-failure-ran");
        let config: crate::services::hooks::HooksConfig =
            serde_json::from_value(serde_json::json!({
                "PostToolUseFailure": [{
                    "matcher": "TaskUpdate",
                    "hooks": [{ "type": "command", "command": format!("touch '{}'", marker.display()), "timeout": 5 }]
                }]
            }))
            .unwrap();
        let args = serde_json::json!({ "taskId": "4", "subject": "Renamed" });

        let result =
            crate::services::tools::tool_execution::check_permissions_and_call_tool_with_config(
                &request(&args),
                crate::types::permissions::PermissionPromptChoice::AllowOnce,
                &crate::tool::ToolUseContext::default(),
                None,
                &crate::services::hooks::test_support::registered_config(&config),
                Vec::new(),
            )
            .await;

        let message = result.message.expect("the call answers its tool use");
        let block = match &message.kind {
            crate::types::message::RenderableMessageKind::User { message } => {
                match message.first_content_block() {
                    Some(crate::types::message::UserContent::ToolResult(block)) => block.clone(),
                    other => panic!("expected a tool_result, got {other:?}"),
                }
            }
            other => panic!("expected a user tool_result row, got {other:?}"),
        };
        let expected = format!("EACCES: permission denied, open '{}'", path.display());
        assert_eq!(block.content, expected);
        assert!(block.is_error);
        assert_eq!(
            block.tool_use_result,
            Some(serde_json::Value::String(format!("Error: {expected}")))
        );
        assert!(
            marker.exists(),
            "PostToolUseFailure runs for a call that threw"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// CC `TaskUpdateTool.ts:300-311`: `blockTask`'s `false` for a task that
    /// does not exist is ignored, and `updatedFields` still gains `blocks`.
    #[test]
    fn add_blocks_naming_a_missing_task_still_reports_blocks_like_official() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-add-blocks-missing");
        seed("4", None);

        let output = super::task_update_output(&serde_json::json!({
            "taskId": "4",
            "addBlocks": ["99"]
        }))
        .expect("a missing target throws nothing");

        assert!(output.success);
        assert_eq!(output.updated_fields, vec!["blocks".to_string()]);
        let stored =
            crate::utils::tasks::get_task(&crate::utils::tasks::get_task_list_id(), "4").unwrap();
        assert!(stored.blocks.is_empty(), "nothing links to a missing task");
    }

    /// CC `TaskUpdateTool.ts:276-298`: `updates.owner &&` skips the
    /// assignment message for an empty owner, which is still written as the
    /// owner; a named owner gets one in its inbox.
    #[test]
    fn an_empty_owner_writes_no_assignment_message_like_official() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _mailbox_lock = crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
            .lock()
            .unwrap();
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-empty-owner");
        let _teams = EnvVarGuard::set("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1");
        crate::utils::teammate::clear_dynamic_team_context();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        seed("4", None);
        seed("5", None);
        let list_id = crate::utils::tasks::get_task_list_id();

        let empty = super::task_update_output(&serde_json::json!({
            "taskId": "4",
            "owner": ""
        }))
        .unwrap();
        assert!(empty.success);
        assert_eq!(empty.updated_fields, vec!["owner".to_string()]);
        assert_eq!(
            crate::utils::tasks::get_task(&list_id, "4")
                .unwrap()
                .owner
                .as_deref(),
            Some("")
        );
        assert!(
            crate::utils::teammate_mailbox::read_mailbox("", Some(&list_id)).is_empty(),
            "no inbox is written for an empty owner"
        );

        let named = super::task_update_output(&serde_json::json!({
            "taskId": "5",
            "owner": "bob"
        }))
        .unwrap();
        assert!(named.success);
        let inbox = crate::utils::teammate_mailbox::read_mailbox("bob", Some(&list_id));
        assert_eq!(inbox.len(), 1, "a named owner is told");
        assert!(inbox[0].text.contains("\"task_assignment\""));
    }

    /// CC `TaskUpdateTool.ts:216-224`: a delete that fails (`deleteTask`'s
    /// `false`, `utils/tasks.ts:398-441`) answers `success: false` with no
    /// fields and no status change.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_delete_that_fails_reports_no_fields_and_no_status_change_like_official() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _temp = crate::utils::tasks::TempTaskConfig::new("update-delete-fails");
        seed("4", None);
        let list_id = crate::utils::tasks::get_task_list_id();
        let _dir_mode = ModeGuard::set(&crate::utils::tasks::get_tasks_dir(&list_id), 0o555);
        let args = serde_json::json!({ "taskId": "4", "status": "deleted" });

        let result = super::TaskUpdateTool
            .call(
                &args,
                &request(&args),
                &crate::tool::ToolUseContext::default(),
                None,
                None,
                None,
            )
            .await;

        let crate::tool::ToolOutput::TaskUpdate(output) = &result.data else {
            panic!("a failed delete is the tool's own output, not a throw");
        };
        assert!(!output.success);
        assert_eq!(output.error.as_deref(), Some("Failed to delete task"));
        assert!(output.updated_fields.is_empty());
        assert_eq!(output.status_change, None);
        let recorded = super::TaskUpdateTool.tool_use_result(&result.data).unwrap();
        assert_eq!(
            recorded,
            serde_json::json!({
                "success": false,
                "taskId": "4",
                "updatedFields": [],
                "error": "Failed to delete task"
            })
        );
        assert!(crate::utils::tasks::get_task(&list_id, "4").is_some());
    }
}
