//! Maps to: CC `components/agents/new-agent-creation/wizard-steps/ConfirmStepWrapper.tsx:1-112`.
//!
//! Telemetry is omitted by policy. The wrapper persists the file, adds the
//! agent to the session's definitions, and uses iocraft's raw-mode-safe
//! external editor handoff when requested.

use super::confirm_step::ConfirmStep;
use crate::components::agents::agent_file_utils::{
    AgentFileSource, get_new_agent_file_path, save_agent_to_file,
};
use crate::components::agents::new_agent_creation::types::{AgentWizardFinal, final_agent};
use crate::components::agents::tool_selector::AgentToolOption;
use crate::components::wizard::use_wizard;
use crate::state::app_state::use_set_app_state;
use crate::tools::agent_tool::agent_memory::AgentMemoryScope;
use crate::tools::agent_tool::load_agents_dir::{
    AgentDefinition, AgentDefinitionSource, get_active_agents_from_list,
};
use crate::utils::prompt_editor::{EditorResult, ExternalEditorRuntime};
use iocraft::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

fn source(value: &str) -> AgentFileSource {
    match value {
        "userSettings" => AgentFileSource::UserSettings,
        "policySettings" => AgentFileSource::PolicySettings,
        "localSettings" => AgentFileSource::LocalSettings,
        _ => AgentFileSource::ProjectSettings,
    }
}

fn memory(value: Option<&str>) -> Option<AgentMemoryScope> {
    match value {
        Some("user") => Some(AgentMemoryScope::User),
        Some("project") => Some(AgentMemoryScope::Project),
        Some("local") => Some(AgentMemoryScope::Local),
        _ => None,
    }
}

/// The wizard's `finalAgent` as it joins `allAgents`: the fields
/// `ColorStep.tsx:24-34` and `MemoryStep.tsx:59-72` give it, no file name
/// among them. Its prompt is the typed one; `get_system_prompt` adds the
/// memory.
fn definition(agent: &AgentWizardFinal) -> AgentDefinition {
    AgentDefinition {
        agent_type: agent.agent_type.clone(),
        when_to_use: agent.when_to_use.clone(),
        system_prompt: Some(agent.system_prompt.clone()),
        model: agent.model.clone(),
        effort: None,
        tools: agent.tools.clone(),
        disallowed_tools: None,
        skills: None,
        color: agent.color.clone(),
        omit_claude_md: false,
        critical_system_reminder_experimental: None,
        mcp_servers: None,
        hooks: None,
        required_mcp_servers: None,
        permission_mode: None,
        max_turns: None,
        background: false,
        initial_prompt: None,
        memory: memory(agent.memory.as_deref()),
        isolation: None,
        pending_snapshot_update: None,
        filename: None,
        base_dir: None,
        plugin: None,
        source: match agent.source.as_str() {
            "userSettings" => AgentDefinitionSource::UserSettings,
            "policySettings" => AgentDefinitionSource::PolicySettings,
            _ => AgentDefinitionSource::ProjectSettings,
        },
    }
}

fn save(agent: &AgentWizardFinal) -> Result<(), String> {
    save_agent_to_file(
        source(&agent.source),
        &agent.agent_type,
        &agent.when_to_use,
        agent.tools.as_deref(),
        &agent.system_prompt,
        true,
        agent.color.as_deref(),
        agent.model.as_deref(),
        memory(agent.memory.as_deref()),
        None,
        &crate::bootstrap::state::get_original_cwd(),
        &crate::utils::env_utils::get_claude_config_home_dir(),
    )
    .map(|_| ())
}

#[derive(Default, Props)]
pub struct ConfirmStepWrapperProps<'a> {
    pub tools: Vec<AgentToolOption>,
    pub existing_agents: Vec<AgentDefinition>,
    pub on_complete: HandlerMut<'a, String>,
}

#[component]
pub fn ConfirmStepWrapper<'a>(
    props: &mut ConfirmStepWrapperProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let wizard = use_wizard(&mut hooks);
    let set_app_state = use_set_app_state(&mut hooks);
    let agent = final_agent(&wizard.wizard_data);
    let mut save_error = hooks.use_state(|| None::<String>);
    let mut pending = hooks.use_state(|| None::<bool>);
    let mut editor_result = hooks.use_state(|| None::<(String, EditorResult)>);
    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    let editor_channel =
        hooks.use_const(|| Arc::new(async_channel::unbounded::<(String, PathBuf)>()));
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok((agent_type, path)) = editor_receiver.recv().await {
            let result = match editor_runtime {
                Some(runtime) => runtime.edit_file(&path).await,
                None => EditorResult {
                    content: None,
                    error: Some("External editor is unavailable".to_string()),
                },
            };
            editor_result.set(Some((agent_type, result)));
        }
    });
    let completed_editor = { editor_result.read().clone() };
    if let Some((agent_type, _result)) = completed_editor {
        editor_result.set(None);
        // CC ConfirmStepWrapper.tsx:85-88.
        (props.on_complete)(format!(
            "Created agent: {} and opened in editor. If you made edits, restart to load the latest version.",
            chalk::Chalk::new().bold().apply(&agent_type)
        ));
    }
    let action = { *pending.read() };
    if let Some(open_editor) = action {
        pending.set(None);
        if let Some(agent) = &agent {
            match save(agent) {
                Ok(()) => {
                    // CC `:49-64`, before the editor opens.
                    set_app_state.replace_with(|state| {
                        let mut next = state.agent_definitions.as_ref().clone();
                        next.all_agents.push(definition(agent));
                        next.active_agents = get_active_agents_from_list(&next.all_agents);
                        state.agent_definitions = Arc::new(next);
                    });
                    if open_editor {
                        match get_new_agent_file_path(
                            source(&agent.source),
                            &agent.agent_type,
                            &crate::bootstrap::state::get_original_cwd(),
                            &crate::utils::env_utils::get_claude_config_home_dir(),
                        ) {
                            Ok(path) => {
                                let _ = editor_channel.0.try_send((agent.agent_type.clone(), path));
                            }
                            Err(error) => save_error.set(Some(error)),
                        }
                    } else {
                        (props.on_complete)(format!(
                            "Created agent: {}",
                            chalk::Chalk::new().bold().apply(&agent.agent_type)
                        ));
                    }
                }
                Err(error) => save_error.set(Some(error)),
            }
        }
    }
    let mut save_pending = pending;
    let mut edit_pending = pending;
    element! {
        ConfirmStep(
            tools: props.tools.clone(), existing_agents: props.existing_agents.clone(), error: save_error.read().clone(),
            on_save: move |_| save_pending.set(Some(false)),
            on_save_and_edit: move |_| edit_pending.set(Some(true)),
        )
    }
}
