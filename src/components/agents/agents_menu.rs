//! Maps to: CC `components/agents/AgentsMenu.tsx:1-302`.

use super::agent_detail::AgentDetail;
use super::agent_editor::AgentEditor;
use super::agent_file_utils::delete_agent_from_file;
use super::agent_navigation_footer::AgentNavigationFooter;
use super::agents_list::{AgentsList, AgentsListSource, ResolvedAgent, resolve_agent_overrides};
use super::new_agent_creation::CreateAgentWizard;
use super::new_agent_creation::wizard_steps::choice::WizardChoice;
use super::tool_selector::AgentToolOption;
use crate::components::custom_select::SelectOptionData;
use crate::components::design_system::dialog::Dialog;
use crate::state::app_state::{use_app_state, use_set_app_state};
use crate::tools::agent_tool::load_agents_dir::{
    AgentDefinition, AgentDefinitionSource, get_active_agents_from_list,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

#[derive(Clone, Debug)]
enum MenuMode {
    List,
    Create,
    Agent(AgentDefinition),
    View(AgentDefinition),
    Edit(AgentDefinition),
    Delete(AgentDefinition),
}

fn editable(agent: &AgentDefinition) -> bool {
    !matches!(
        agent.source,
        AgentDefinitionSource::BuiltIn
            | AgentDefinitionSource::Plugin
            | AgentDefinitionSource::FlagSettings
    )
}

fn fresh_agent(all: &[AgentDefinition], requested: &AgentDefinition) -> AgentDefinition {
    all.iter()
        .find(|agent| agent.agent_type == requested.agent_type && agent.source == requested.source)
        .cloned()
        .unwrap_or_else(|| requested.clone())
}

#[derive(Default, Props)]
pub struct AgentsMenuProps<'a> {
    pub tools: Vec<AgentToolOption>,
    /// CC `onExit: (result?, options?) => void`, the command's onDone.
    pub on_exit: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

#[component]
pub fn AgentsMenu<'a>(
    props: &mut AgentsMenuProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:44-48`: the session's definitions, which each change writes back.
    let mut definitions = use_app_state(&mut hooks, |state| state.agent_definitions.clone());
    let set_app_state = use_set_app_state(&mut hooks);
    let mut mode = hooks.use_state(|| MenuMode::List);
    let mut changes = hooks.use_state(Vec::<String>::new);
    let mut pending_menu = hooks.use_state(|| None::<String>);
    let mut pending_delete = hooks.use_state(|| None::<AgentDefinition>);
    let mut pending_created = hooks.use_state(|| None::<String>);
    let mut pending_edited = hooks.use_state(|| None::<(String, AgentDefinition)>);
    let mut pending_exit = hooks.use_state(|| None::<crate::types::command::LocalCommandUiDone>);

    let exit = { pending_exit.read().clone() };
    if let Some(done) = exit {
        pending_exit.set(None);
        (props.on_exit)(done);
    }

    let menu_action = { pending_menu.read().clone() };
    if let Some(action) = menu_action {
        pending_menu.set(None);
        let current = mode.read().clone();
        if let MenuMode::Agent(agent) = current {
            match action.as_str() {
                "view" => mode.set(MenuMode::View(agent)),
                "edit" => mode.set(MenuMode::Edit(agent)),
                "delete" => mode.set(MenuMode::Delete(agent)),
                "back" => mode.set(MenuMode::List),
                _ => {}
            }
        }
    }
    let delete = { pending_delete.read().clone() };
    if let Some(agent) = delete {
        pending_delete.set(None);
        match delete_agent_from_file(
            &agent,
            &crate::bootstrap::state::get_original_cwd(),
            &crate::utils::env_utils::get_claude_config_home_dir(),
        ) {
            Ok(()) => {
                // CC `:82-95`. This frame draws the list without it too.
                definitions = set_app_state.replace_with(|state| {
                    let mut next = state.agent_definitions.as_ref().clone();
                    next.all_agents.retain(|candidate| {
                        !(candidate.agent_type == agent.agent_type
                            && candidate.source == agent.source)
                    });
                    next.active_agents = get_active_agents_from_list(&next.all_agents);
                    state.agent_definitions = Arc::new(next);
                    Arc::clone(&state.agent_definitions)
                });
                // CC AgentsMenu.tsx:97-100.
                let mut next_changes = changes.read().clone();
                next_changes.push(format!(
                    "Deleted agent: {}",
                    chalk::Chalk::new().bold().apply(&agent.agent_type)
                ));
                changes.set(next_changes);
                mode.set(MenuMode::List);
            }
            // CC :102-104: logged only, not a change; the confirmation stays.
            Err(error) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            }
        }
    }
    let created = { pending_created.read().clone() };
    if let Some(message) = created {
        pending_created.set(None);
        let mut next_changes = changes.read().clone();
        next_changes.push(message);
        changes.set(next_changes);
        mode.set(MenuMode::List);
    }
    let edited = { pending_edited.read().clone() };
    if let Some((message, agent)) = edited {
        pending_edited.set(None);
        let mut next_changes = changes.read().clone();
        next_changes.push(message);
        changes.set(next_changes);
        // CC `:354-357`: the change is recorded and the agent's menu is back.
        mode.set(MenuMode::Agent(agent));
    }

    let snapshot = definitions.all_agents.clone();
    let active = definitions.active_agents.clone();
    let tool_names = props
        .tools
        .iter()
        .filter(|tool| tool.available_to_custom_agent)
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    let theme = hooks.use_context::<Theme>();
    let current_mode = { mode.read().clone() };
    match current_mode {
        MenuMode::List => {
            let resolved: Vec<ResolvedAgent> = resolve_agent_overrides(&snapshot, &active);
            let changes_snapshot = changes.read().clone();
            let exit_changes = changes_snapshot.clone();
            let mut exit = pending_exit;
            let mut open_agent = mode;
            let mut create = mode;
            return element! { Fragment {
                AgentsList(
                    source: Some(AgentsListSource::All), agents: resolved, changes: changes_snapshot,
                    // CC AgentsMenu.tsx:135-143: the changes take the default
                    // display, a plain dismissal is system.
                    on_back: move |_| {
                        let message = if exit_changes.is_empty() { "Agents dialog dismissed".to_string() } else { format!("Agent changes:\n{}", exit_changes.join("\n")) };
                        exit.set(Some(crate::types::command::LocalCommandUiDone {
                            result: Some(message),
                            display: exit_changes.is_empty().then_some(crate::types::command::CommandResultDisplay::System),
                            ..Default::default()
                        }));
                    },
                    on_select: move |agent| open_agent.set(MenuMode::Agent(agent)),
                    on_create_new: move |_| create.set(MenuMode::Create),
                )
                AgentNavigationFooter()
            }}.into_any();
        }
        MenuMode::Create => {
            let mut complete = pending_created;
            let mut cancel = mode;
            element! { CreateAgentWizard(
                tools: props.tools.clone(), existing_agents: active,
                on_complete: move |message| complete.set(Some(message)),
                on_cancel: move |_| cancel.set(MenuMode::List),
            ) }
            .into_any()
        }
        MenuMode::Agent(requested) => {
            let agent = fresh_agent(&snapshot, &requested);
            let mut options = vec![SelectOptionData {
                label: "View agent".to_string(),
                value: "view".to_string(),
                ..Default::default()
            }];
            if editable(&agent) {
                options.push(SelectOptionData {
                    label: "Edit agent".to_string(),
                    value: "edit".to_string(),
                    ..Default::default()
                });
                options.push(SelectOptionData {
                    label: "Delete agent".to_string(),
                    value: "delete".to_string(),
                    ..Default::default()
                });
            }
            options.push(SelectOptionData {
                label: "Back".to_string(),
                value: "back".to_string(),
                ..Default::default()
            });
            let last_change = changes.read().last().cloned();
            let mut select = pending_menu;
            let mut back = mode;
            element! { Fragment {
                Dialog(title: agent.agent_type.clone(), hide_input_guide: true, on_cancel: move |_| back.set(MenuMode::List)) {
                    View(flex_direction: FlexDirection::Column) {
                        WizardChoice(options: options, on_select: move |value| select.set(Some(value)), on_cancel: move |_| back.set(MenuMode::List))
                        #(last_change.map(|message| element! { View(margin_top: 1u32) { Text(content: message, color: theme.inactive) } }))
                    }
                }
                AgentNavigationFooter()
            }}.into_any()
        }
        MenuMode::View(requested) => {
            let agent = fresh_agent(&snapshot, &requested);
            let for_back = agent.clone();
            let for_cancel = agent.clone();
            let mut back = mode;
            let mut cancel = mode;
            element! { Fragment {
                Dialog(title: agent.agent_type.clone(), hide_input_guide: true, on_cancel: move |_| cancel.set(MenuMode::Agent(for_cancel.clone()))) {
                    AgentDetail(agent: Some(agent), available_tool_names: tool_names, on_back: move |_| back.set(MenuMode::Agent(for_back.clone())))
                }
                AgentNavigationFooter(instructions: Some("Press Enter or Esc to go back".to_string()))
            }}.into_any()
        }
        MenuMode::Delete(requested) => {
            let agent = fresh_agent(&snapshot, &requested);
            let cancel_agent = agent.clone();
            let no_agent_for_select = agent.clone();
            let no_agent_for_cancel = agent.clone();
            let mut cancel = mode;
            let mut select_cancel = mode;
            let mut delete = pending_delete;
            element! { Fragment {
                Dialog(title: "Delete agent".to_string(), color: Some(theme.error), on_cancel: move |_| cancel.set(MenuMode::Agent(cancel_agent.clone()))) {
                    View(flex_direction: FlexDirection::Column) {
                        MixedText(contents: vec![MixedTextContent::new("Are you sure you want to delete the agent "), MixedTextContent::new(agent.agent_type.clone()).weight(Weight::Bold), MixedTextContent::new("?")])
                        View(margin_top: 1u32) { Text(content: format!("Source: {}", agent.source.official_name()), color: theme.inactive) }
                        View(margin_top: 1u32) {
                            WizardChoice(
                                options: vec![
                                    SelectOptionData { label: "Yes, delete".to_string(), value: "yes".to_string(), ..Default::default() },
                                    SelectOptionData { label: "No, cancel".to_string(), value: "no".to_string(), ..Default::default() },
                                ],
                                on_select: move |value| if value == "yes" { delete.set(Some(agent.clone())); } else { select_cancel.set(MenuMode::Agent(no_agent_for_select.clone())); },
                                on_cancel: move |_| select_cancel.set(MenuMode::Agent(no_agent_for_cancel.clone())),
                            )
                        }
                    }
                }
                AgentNavigationFooter(instructions: Some("Press ↑↓ to navigate, Enter to select, Esc to cancel".to_string()))
            }}.into_any()
        }
        MenuMode::Edit(requested) => {
            let agent = fresh_agent(&snapshot, &requested);
            let back_agent = agent.clone();
            let save_agent = agent.clone();
            let edited_agent = agent.clone();
            let mut back = mode;
            let mut saved = pending_edited;
            element! { Fragment {
                Dialog(title: format!("Edit agent: {}", agent.agent_type), hide_input_guide: true, on_cancel: move |_| back.set(MenuMode::Agent(back_agent.clone()))) {
                    AgentEditor(
                        agent: Some(agent), tools: props.tools.clone(),
                        on_saved: move |message| saved.set(Some((message, edited_agent.clone()))),
                        on_back: move |_| back.set(MenuMode::Agent(save_agent.clone())),
                    )
                }
                AgentNavigationFooter()
            }}.into_any()
        }
    }
}
