//! Incremental port of official `TaskGetTool/TaskGetTool.ts`.
//! `renderToolUseMessage()` returns `null` and the tool does not define a
//! visible success result renderer; recorded successes are therefore hidden in
//! the main transcript, while model-facing content remains session data only.

pub mod prompt;
pub mod ui;

/// Maps to: CC `TaskGetTool` metadata.
/// Maps to: CC `TaskGetTool.ts:13-17` `inputSchema`.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod;
        zod::strict_object(vec![(
            "taskId",
            zod::string().describe("The ID of the task to retrieve"),
        )])
    })
}

pub fn task_get_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: prompt::TASK_GET_TOOL_NAME.to_string(),
        description: prompt::PROMPT.to_string(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// CC `tools/TaskGetTool/TaskGetTool.ts` outputSchema (:20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskGetTaskOutput {
    pub(crate) id: String,
    pub(crate) subject: String,
    pub(crate) description: String,
    pub(crate) status: String,
    pub(crate) blocks: Vec<String>,
    pub(crate) blocked_by: Vec<String>,
}

/// CC `tools/TaskGetTool/TaskGetTool.ts` outputSchema (:20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskGetOutput {
    pub(crate) task: Option<TaskGetTaskOutput>,
}

/// Fetch one task from the disk TodoV2 store.
/// Maps to: CC `tools/TaskGetTool/TaskGetTool.ts` `call` (:73), which
/// delegates to `utils/tasks.ts` `getTask` (:310).
pub(crate) fn task_get_output(input: &serde_json::Value) -> TaskGetOutput {
    // CC destructures only `taskId` — the strict schema admits no alias.
    let task_id = input
        .get("taskId")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let list_id = crate::utils::tasks::get_task_list_id();
    let task = crate::utils::tasks::get_task(&list_id, task_id).map(|task| TaskGetTaskOutput {
        id: task.id,
        subject: task.subject,
        description: task.description,
        status: task.status,
        blocks: task.blocks,
        blocked_by: task.blocked_by,
    });
    TaskGetOutput { task }
}

/// Serializes [`TaskGetOutput`] to CC's `toolUseResult` wire shape — the
/// `call()` construction order (`TaskGetTool.ts:73-96`), camelCase keys.
pub(crate) fn output_to_value(output: &TaskGetOutput) -> serde_json::Value {
    match output.task.as_ref() {
        None => serde_json::json!({ "task": null }),
        Some(task) => serde_json::json!({
            "task": {
                "id": task.id,
                "subject": task.subject,
                "description": task.description,
                "status": task.status,
                "blocks": task.blocks,
                "blockedBy": task.blocked_by,
            }
        }),
    }
}

fn task_get_view(task: &TaskGetTaskOutput) -> ui::TaskGetView {
    ui::TaskGetView {
        id: task.id.clone(),
        subject: task.subject.clone(),
        description: task.description.clone(),
        status: task.status.clone(),
        blocked_by: task.blocked_by.clone(),
        blocks: task.blocks.clone(),
    }
}

/// Behavioral half of CC `TaskGetTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct TaskGetTool;

impl crate::tool::ToolCall for TaskGetTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "TaskGet"
    }

    /// Maps to: CC `TaskGetTool.ts:45-47` `async prompt() { return PROMPT }`
    /// — same source the wire schema renders eagerly.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::PROMPT.to_string()
    }

    /// Maps to: CC `TaskGetTool.ts:58-60` `isEnabled()`.
    fn is_enabled(&self) -> bool {
        crate::utils::tasks::is_todo_v2_enabled()
    }

    /// Maps to: CC `TaskGetTool.isConcurrencySafe(...)`.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `TaskGetTool.ts:64-66` `isReadOnly()`.
    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    /// Maps to: CC `TaskGetTool.ts:40` `searchHint`.
    fn search_hint(&self) -> Option<&'static str> {
        Some("retrieve a task by ID")
    }

    /// Maps to: CC `TaskGetTool.ts:57` `shouldDefer: true`.
    fn should_defer(&self) -> bool {
        true
    }

    /// Maps to: CC `TaskGetTool.ts:67-69` `toAutoClassifierInput` —
    /// `input.taskId`.
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        args.get("taskId")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        _context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            let _ = request;
            crate::tool::ToolResult {
                data: crate::tool::ToolOutput::TaskGet(task_get_output(args)),
                new_messages: Vec::new(),
            }
        })
    }

    /// Maps to: CC `tools/TaskGetTool/TaskGetTool.ts`
    /// `mapToolResultToToolResultBlockParam` (:99-127).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::TaskGet(output) => {
                let view = output.task.as_ref().map(task_get_view);
                (
                    ui::map_tool_result_content(view.as_ref()),
                    crate::types::message::ToolResultStatus::Success,
                )
            }
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>TaskGet returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording this tool's `Output` (the `call()` data) as the
    /// message's `toolUseResult`.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::TaskGet(output) => Some(output_to_value(output)),
            _ => None,
        }
    }

    // CC `TaskGetTool` defines no `renderToolResultMessage` — the render
    // layer hides success rows by name (`success_tool_result_is_nonvisual`).
}
