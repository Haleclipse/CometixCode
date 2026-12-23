//! Maps to: CC `commands/context/context.tsx`.

use super::ContextCommandRequest;
use crate::components::context_visualization::ContextVisualization;
use crate::constants::query_source::QuerySource;
use crate::utils::analyze_context::{AnalyzeContextUsageInput, ContextData, analyze_context_usage};
use iocraft::prelude::*;

/// Maps to: CC `commands/context/context.tsx#toApiView` followed by
/// `microcompactMessages(apiView)` and `analyzeContextUsage(...)`.
pub fn collect_context_data(request: &ContextCommandRequest) -> ContextData {
    let api_view =
        crate::utils::messages::get_messages_after_compact_boundary(&request.context.messages);
    // CONTEXT_COLLAPSE `projectView` remains an explicit service seam: the
    // rebuild feature has no local projection operation yet.
    let compacted = crate::services::compact::micro_compact::microcompact_messages(
        api_view.clone(),
        &request.context,
        &QuerySource::Prompt,
    )
    .messages;

    let app_state = request.context.get_app_state();
    let model = request
        .context
        .main_loop_model
        .clone()
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model);
    // CC `analyzeContext.ts:529` `getSlashCommandInfo(getCwd())`.
    let cwd = crate::utils::cwd::get_cwd();

    analyze_context_usage(AnalyzeContextUsageInput {
        messages: &compacted,
        model: &model,
        tool_permission_context: &app_state.tool_permission_context,
        tools: &request.context.tools,
        agent_definitions: &app_state.agent_definitions,
        terminal_width: request.terminal_width,
        tool_use_context_options: Some(&request.context.options()),
        system_prompt_overrides: &request.system_prompt_overrides,
        // CC passes `undefined` here, so a session run as an agent is counted
        // with the default prompt (`context.tsx:60`).
        main_thread_agent_definition: None,
        original_messages: Some(&api_view),
        cwd: &cwd,
        // CC keeps theme keys in the data and resolves them under the
        // ThemeProvider `renderToAnsiString` mounts; the port resolves them
        // here, against the theme that provider starts with.
        theme: *crate::utils::theme::get_theme(
            crate::components::design_system::theme_provider::initial_theme_name(),
        ),
    })
}

/// Maps to: CC `commands/context/context.tsx#call`.
///
/// The REPL invokes this on its command worker, so memory/config discovery and
/// static rendering never execute in the retained update frame.
///
/// The terminal width sizes the grid (`analyzeContextUsage(…, terminalWidth)`,
/// `:46-58`); the layout is 80 columns whatever the terminal:
/// `renderToAnsiString(<ContextVisualization/>)` (`:65`) passes no width, so
/// its PassThrough stream has no `columns` and Ink falls back to 80
/// (`ink.tsx:257`, `staticRender.tsx:64-71`). The transcript then wraps the
/// output to the terminal like any other command output.
pub async fn call(request: &ContextCommandRequest) -> Result<String, String> {
    let data = collect_context_data(request);
    Ok(crate::utils::static_render::render_to_ansi_string(
        element! { ContextVisualization(data: data) }.into_any(),
        None,
    )
    .await)
}
