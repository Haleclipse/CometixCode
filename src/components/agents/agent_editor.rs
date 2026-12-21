//! Maps to: CC `components/agents/AgentEditor.tsx:1-229`.
//!
//! Inline tools/model/color editing and persistence are ported. External files
//! use iocraft's raw-mode-safe child-process handoff; owner state refresh is
//! callback-driven.

use super::agent_file_utils::{get_actual_agent_file_path, update_agent_file};
use super::color_picker::ColorPicker;
use super::model_selector::ModelSelector;
use super::tool_selector::{AgentToolOption, ToolSelector};
use super::utils::get_agent_source_display_name;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::tools::agent_tool::agent_color_manager::{AgentColorName, parse_agent_color_name};
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::utils::prompt_editor::{EditorResult, ExternalEditorRuntime};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EditMode {
    #[default]
    Menu,
    Tools,
    Color,
    Model,
}

#[derive(Clone, Debug)]
enum SaveChange {
    Tools(Option<Vec<String>>),
    Color(Option<AgentColorName>),
    Model(Option<String>),
}

#[derive(Default, Props)]
pub struct AgentEditorProps<'a> {
    pub agent: Option<AgentDefinition>,
    pub tools: Vec<AgentToolOption>,
    pub on_saved: HandlerMut<'a, String>,
    pub on_back: HandlerMut<'a, ()>,
}

#[component]
pub fn AgentEditor<'a>(
    props: &mut AgentEditorProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let Some(agent) = props.agent.clone() else {
        return element! { Fragment }.into_any();
    };
    let mut mode = hooks.use_state(EditMode::default);
    let mut error = hooks.use_state(|| None::<String>);
    let mut pending_menu = hooks.use_state(|| None::<String>);
    let mut pending_save = hooks.use_state(|| None::<SaveChange>);
    let mut editor_result = hooks.use_state(|| None::<EditorResult>);
    let editor_runtime = hooks
        .try_use_context::<ExternalEditorRuntime>()
        .map(|runtime| *runtime);
    let editor_channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<PathBuf>()));
    let editor_receiver = editor_channel.1.clone();
    hooks.use_future(async move {
        while let Ok(path) = editor_receiver.recv().await {
            let result = match editor_runtime {
                Some(runtime) => runtime.edit_file(&path).await,
                None => EditorResult {
                    content: None,
                    error: Some("External editor is unavailable".to_string()),
                },
            };
            editor_result.set(Some(result));
        }
    });
    let completed_editor = { editor_result.read().clone() };
    if let Some(result) = completed_editor {
        editor_result.set(None);
        if let Some(message) = result.error {
            error.set(Some(message));
        } else if result.content.is_some() {
            error.set(None);
            (props.on_saved)(format!(
                "Opened {} in editor. If you made edits, restart to load the latest version.",
                agent.agent_type
            ));
        }
    }
    let menu_action = { pending_menu.read().clone() };
    if let Some(action) = menu_action {
        pending_menu.set(None);
        error.set(None);
        match action.as_str() {
            "open" => match get_actual_agent_file_path(
                &agent,
                &crate::bootstrap::state::get_original_cwd(),
                &crate::utils::env_utils::get_claude_config_home_dir(),
            ) {
                Ok(path) => {
                    let _ = editor_channel.0.try_send(path);
                }
                Err(message) => error.set(Some(message)),
            },
            "tools" => mode.set(EditMode::Tools),
            "model" => mode.set(EditMode::Model),
            "color" => mode.set(EditMode::Color),
            _ => {}
        }
    }
    let save = { pending_save.read().clone() };
    if let Some(change) = save {
        pending_save.set(None);
        let (tools, color, model) = match change {
            SaveChange::Tools(tools) => (tools, agent.color.clone(), agent.model.clone()),
            SaveChange::Color(color) => (
                agent.tools.clone(),
                color.map(|value| value.official_name().to_string()),
                agent.model.clone(),
            ),
            SaveChange::Model(model) => (agent.tools.clone(), agent.color.clone(), model),
        };
        let result = update_agent_file(
            &agent,
            &agent.when_to_use,
            tools.as_deref(),
            agent.system_prompt.as_deref().unwrap_or_default(),
            color.as_deref(),
            model.as_deref(),
            agent.memory,
            agent.effort.as_ref(),
            &crate::bootstrap::state::get_original_cwd(),
            &crate::utils::env_utils::get_claude_config_home_dir(),
        );
        mode.set(EditMode::Menu);
        match result {
            Ok(_) => {
                error.set(None);
                // CC AgentEditor.tsx:122.
                (props.on_saved)(format!(
                    "Updated agent: {}",
                    chalk::Chalk::new().bold().apply(&agent.agent_type)
                ));
            }
            Err(message) => error.set(Some(message)),
        }
    }
    let theme = hooks.use_context::<Theme>();
    // Declared before the match: iocraft resolves hooks by call index, so
    // creating this only in the `Menu` arm shifts every later hook as soon as
    // the mode changes, and the next render panics with "Unexpected hook
    // type!". The state is only consulted inside that arm.
    let mut back = hooks.use_state(|| false);
    // CC `:50` `selectedMenuIndex`.
    let mut selected_menu_index = hooks.use_state(|| 0usize);
    // CC `:142-149` handleEscape under `:169` `useKeybinding('confirm:no',
    // …, { context: 'Confirmation' })`, active in every mode: the menu goes
    // back, an edit view returns to the menu.
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|value| value.clone());
    let mut escape_mode = mode;
    let mut escape_back = back;
    let mut escape_error = error;
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        ContextName::Confirmation,
        || true,
        move || {
            escape_error.set(None);
            if escape_mode.get() == EditMode::Menu {
                escape_back.set(true);
            } else {
                escape_mode.set(EditMode::Menu);
            }
            true
        },
    );
    match mode.get() {
        EditMode::Menu => {
            if back.get() {
                back.set(false);
                (props.on_back)(());
            }
            // CC `:132-140` menuItems and `:171-197` renderMenu: plain rows,
            // the selected one in `suggestion` behind `figures.pointer`, keys
            // from the focused Box's onKeyDown (`:151-167`) — up/down clamp
            // at the ends, return runs the item's action.
            const MENU_ITEMS: [(&str, &str); 4] = [
                ("Open in editor", "open"),
                ("Edit tools", "tools"),
                ("Edit model", "model"),
                ("Edit color", "color"),
            ];
            let selected = selected_menu_index.get().min(MENU_ITEMS.len() - 1);
            let pointer = crate::constants::figures::get().pointer;
            let mut select = pending_menu;
            return element! {
                FocusScope(handle_keys: Some(false)) {
                    View(
                        flex_direction: FlexDirection::Column,
                        tab_index: Some(0),
                        auto_focus: true,
                        on_key_down: move |event: ViewKeyboardEvent| match event.key.as_str() {
                            "up" => {
                                event.prevent_default();
                                selected_menu_index.set(selected.saturating_sub(1));
                            }
                            "down" => {
                                event.prevent_default();
                                selected_menu_index.set((selected + 1).min(MENU_ITEMS.len() - 1));
                            }
                            "return" => {
                                event.prevent_default();
                                select.set(Some(MENU_ITEMS[selected].1.to_string()));
                            }
                            _ => {}
                        },
                    ) {
                        Text(content: format!("Source: {}", get_agent_source_display_name(Some(agent.source))), color: theme.inactive)
                        View(margin_top: 1u32, flex_direction: FlexDirection::Column) {
                            #(MENU_ITEMS.iter().enumerate().map(|(index, (label, _))| {
                                let is_selected = index == selected;
                                element! {
                                    Text(
                                        content: format!("{}{label}", if is_selected { format!("{pointer} ") } else { "  ".to_string() }),
                                        color: is_selected.then_some(theme.suggestion),
                                    )
                                }
                            }))
                        }
                        #(error.read().clone().map(|message| element! { View(margin_top: 1u32) { Text(content: message, color: theme.error) } }))
                    }
                }
            }.into_any();
        }
        EditMode::Tools => {
            let mut save = pending_save;
            let mut cancel = mode;
            element! { ToolSelector(
                tools: props.tools.clone(), initial_tools: agent.tools.clone(),
                on_complete: move |tools| save.set(Some(SaveChange::Tools(tools))),
                on_cancel: move |_| cancel.set(EditMode::Menu),
            ) }
            .into_any()
        }
        EditMode::Color => {
            let mut save = pending_save;
            element! { ColorPicker(
                agent_name: agent.agent_type.clone(), current_color: agent.color.as_deref().and_then(parse_agent_color_name),
                on_confirm: move |color| save.set(Some(SaveChange::Color(color))),
            ) }.into_any()
        }
        EditMode::Model => {
            let mut save = pending_save;
            let mut cancel = mode;
            element! { ModelSelector(
                initial_model: agent.model.clone(),
                on_complete: move |model| save.set(Some(SaveChange::Model(model))),
                on_cancel: move |_| cancel.set(EditMode::Menu),
            ) }
            .into_any()
        }
    }
}
