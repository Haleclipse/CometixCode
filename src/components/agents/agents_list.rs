//! Maps to: CC `components/agents/AgentsList.tsx:1-342`.

use super::utils::get_agent_source_display_name;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::divider::Divider;
use crate::tools::agent_tool::load_agents_dir::{AgentDefinition, AgentDefinitionSource};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentDisplaySource {
    User,
    Project,
    Local,
    Managed,
    Plugin,
    Flag,
    BuiltIn,
}

impl AgentDisplaySource {
    fn from_definition(source: AgentDefinitionSource) -> Self {
        match source {
            AgentDefinitionSource::UserSettings => Self::User,
            AgentDefinitionSource::ProjectSettings => Self::Project,
            AgentDefinitionSource::PolicySettings => Self::Managed,
            AgentDefinitionSource::Plugin => Self::Plugin,
            AgentDefinitionSource::FlagSettings => Self::Flag,
            AgentDefinitionSource::BuiltIn => Self::BuiltIn,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::User => "User agents",
            Self::Project => "Project agents",
            Self::Local => "Local agents",
            Self::Managed => "Managed agents",
            Self::Plugin => "Plugin agents",
            Self::Flag => "CLI arg agents",
            Self::BuiltIn => "Built-in agents",
        }
    }

    /// CC `getOverrideSourceLabel` (`agentDisplay.ts:90-92`):
    /// `getSourceDisplayName(source).toLowerCase()` (`settings/constants.ts:
    /// 46-65`).
    fn override_label(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Local => "local",
            Self::Managed => "managed",
            Self::Plugin => "plugin",
            Self::Flag => "flag",
            Self::BuiltIn => "built-in",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub agent: AgentDefinition,
    pub display_source: AgentDisplaySource,
    pub overridden_by: Option<AgentDisplaySource>,
}

impl ResolvedAgent {
    pub fn from_agent(agent: AgentDefinition) -> Self {
        let display_source = AgentDisplaySource::from_definition(agent.source);
        Self {
            agent,
            display_source,
            overridden_by: None,
        }
    }
}

/// Maps to CC `tools/AgentTool/agentDisplay.ts#resolveAgentOverrides`, kept
/// adjacent to the list projection until the broader agent-display module lands.
pub fn resolve_agent_overrides(
    all_agents: &[AgentDefinition],
    active_agents: &[AgentDefinition],
) -> Vec<ResolvedAgent> {
    use std::collections::{HashMap, HashSet};
    let active = active_agents
        .iter()
        .map(|agent| (agent.agent_type.as_str(), agent.source))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::new();
    all_agents
        .iter()
        .filter_map(|agent| {
            if !seen.insert((agent.agent_type.clone(), agent.source)) {
                return None;
            }
            let display_source = AgentDisplaySource::from_definition(agent.source);
            let overridden_by = active
                .get(agent.agent_type.as_str())
                .copied()
                .filter(|source| *source != agent.source)
                .map(AgentDisplaySource::from_definition);
            Some(ResolvedAgent {
                agent: agent.clone(),
                display_source,
                overridden_by,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentsListSource {
    All,
    Source(AgentDisplaySource),
}

fn source_title(source: AgentsListSource) -> &'static str {
    match source {
        AgentsListSource::All => get_agent_source_display_name(None),
        AgentsListSource::Source(AgentDisplaySource::BuiltIn) => "Built-in agents",
        AgentsListSource::Source(AgentDisplaySource::Plugin) => "Plugin agents",
        AgentsListSource::Source(AgentDisplaySource::User) => "User",
        AgentsListSource::Source(AgentDisplaySource::Project) => "Project",
        AgentsListSource::Source(AgentDisplaySource::Local) => "Project, gitignored",
        AgentsListSource::Source(AgentDisplaySource::Managed) => "Managed",
        AgentsListSource::Source(AgentDisplaySource::Flag) => "Cli flag",
    }
}

const GROUP_ORDER: [AgentDisplaySource; 7] = [
    AgentDisplaySource::User,
    AgentDisplaySource::Project,
    AgentDisplaySource::Local,
    AgentDisplaySource::Managed,
    AgentDisplaySource::Plugin,
    AgentDisplaySource::Flag,
    AgentDisplaySource::BuiltIn,
];

fn selectable_agents(source: AgentsListSource, sorted: &[ResolvedAgent]) -> Vec<ResolvedAgent> {
    let non_builtin = sorted
        .iter()
        .filter(|agent| agent.display_source != AgentDisplaySource::BuiltIn);
    match source {
        AgentsListSource::All => GROUP_ORDER
            .into_iter()
            .filter(|source| *source != AgentDisplaySource::BuiltIn)
            .flat_map(|source| {
                non_builtin
                    .clone()
                    .filter(move |agent| agent.display_source == source)
                    .cloned()
            })
            .collect(),
        AgentsListSource::Source(_) => non_builtin.cloned().collect(),
    }
}

#[derive(Clone, Copy, Debug)]
enum ListAction {
    Previous,
    Next,
    Accept,
    Back,
}

#[derive(Default, Props)]
pub struct AgentsListProps<'a> {
    pub source: Option<AgentsListSource>,
    pub agents: Vec<ResolvedAgent>,
    pub on_back: HandlerMut<'a, ()>,
    pub on_select: HandlerMut<'a, AgentDefinition>,
    pub on_create_new: HandlerMut<'a, ()>,
    pub changes: Vec<String>,
}

#[component]
pub fn AgentsList<'a>(
    props: &mut AgentsListProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let source = props.source.unwrap_or(AgentsListSource::All);
    // CC `:41-44` `[...agents].sort(compareAgentsByName)`.
    let mut sorted = props.agents.clone();
    sorted.sort_by(|left, right| {
        crate::tools::agent_tool::agent_display::compare_agents_by_name(&left.agent, &right.agent)
    });
    let selectable = selectable_agents(source, &sorted);
    let has_create = !props.on_create_new.is_default();
    let mut selected_key = hooks.use_state(|| None::<(String, AgentDisplaySource)>);
    // CC `:36-38`: `isCreateNewSelected` starts true with or without a create
    // row, so the initial-selection effect (`:124-137`), which runs only while
    // it is false, never fires — without a create row no agent is selected
    // until a key moves.
    let mut create_selected = hooks.use_state(|| true);
    let mut pending_action = hooks.use_state(|| None::<ListAction>);

    let action = {
        let value = pending_action.read();
        *value
    };
    if let Some(action) = action {
        pending_action.set(None);
        let total = selectable.len() + usize::from(has_create);
        let current = if create_selected.get() {
            0
        } else {
            selected_key
                .read()
                .as_ref()
                .and_then(|key| {
                    selectable.iter().position(|agent| {
                        (&agent.agent.agent_type, agent.display_source) == (&key.0, key.1)
                    })
                })
                .map(|index| index + usize::from(has_create))
                .unwrap_or(0)
        };
        match action {
            ListAction::Back => (props.on_back)(()),
            ListAction::Accept => {
                if create_selected.get() && has_create {
                    (props.on_create_new)(());
                } else if let Some(key) = selected_key.read().clone() {
                    if let Some(agent) = selectable.iter().find(|agent| {
                        agent.agent.agent_type == key.0 && agent.display_source == key.1
                    }) {
                        (props.on_select)(agent.agent.clone());
                    }
                }
            }
            ListAction::Previous | ListAction::Next if total > 0 => {
                let next = if matches!(action, ListAction::Previous) {
                    if current == 0 { total - 1 } else { current - 1 }
                } else if current + 1 == total {
                    0
                } else {
                    current + 1
                };
                if has_create && next == 0 {
                    create_selected.set(true);
                    selected_key.set(None);
                } else if let Some(agent) = selectable.get(next - usize::from(has_create)) {
                    create_selected.set(false);
                    selected_key.set(Some((agent.agent.agent_type.clone(), agent.display_source)));
                }
            }
            ListAction::Previous | ListAction::Next => {}
        }
    }

    // CC `:139-195` `handleKeyDown`, the list's raw `onKeyDown` (`:248-250`,
    // `:291-293`): only `return`, `up` and `down` — CC's `e.key` names them
    // under any modifier — and no keybinding actions. Escape is `Dialog`'s
    // `onCancel` (`:242`, `:281`). A bare LF (legacy Ctrl+J) is CC's `enter`,
    // not `return`; the crossterm input stream delivers it as Ctrl+J, not
    // Enter, so it does not accept here either.
    hooks.use_propagated_terminal_events({
        let mut pending_action = pending_action;
        move |event| {
            let TerminalEvent::Key(key) = event.event() else {
                return;
            };
            if key.kind == KeyEventKind::Release {
                return;
            }
            let action = match key.code {
                KeyCode::Enter => ListAction::Accept,
                KeyCode::Up => ListAction::Previous,
                KeyCode::Down => ListAction::Next,
                _ => return,
            };
            pending_action.set(Some(action));
        }
    });

    let render_agent = |resolved: &ResolvedAgent| -> AnyElement<'static> {
        let built_in = resolved.display_source == AgentDisplaySource::BuiltIn;
        let selected = !built_in
            && !create_selected.get()
            && selected_key.read().as_ref().is_some_and(|key| {
                key.0 == resolved.agent.agent_type && key.1 == resolved.display_source
            });
        // CC `:74-76`. Each `<Text dimColor={…} color={textColor}>` is
        // ThemedText's inactive foreground whenever `dimColor` holds — it wins
        // over `color` — and `textColor` otherwise.
        let dimmed = built_in || resolved.overridden_by.is_some();
        let text_color = (!built_in && selected).then_some(theme.suggestion);
        let lead_color = if dimmed && !selected {
            Some(theme.inactive)
        } else {
            text_color
        };
        // CC `:78`, `{resolvedModel && …}`.
        let model =
            crate::tools::agent_tool::agent_display::resolve_agent_model_display(&resolved.agent);
        let memory = resolved
            .agent
            .memory
            .map(|memory| memory.official_name().to_string());
        let warning = resolved.overridden_by.map(|source| {
            format!(
                " {} shadowed by {}",
                crate::constants::figures::get().warning,
                source.override_label()
            )
        });
        element! { View(flex_direction: FlexDirection::Row) {
            // CC `AgentsList.tsx:83` `` `${figures.pointer} ` ``.
            Text(content: if built_in { "".to_string() } else if selected { format!("{} ", crate::constants::figures::get().pointer) } else { "  ".to_string() }, color: lead_color)
            Text(content: resolved.agent.agent_type.clone(), color: lead_color)
            // CC `:89`, `:95` `dimColor={true}`.
            #(model.map(|model| element! { Text(content: format!(" · {model}"), color: theme.inactive) }))
            #(memory.map(|memory| element! { Text(content: format!(" · {memory} memory"), color: theme.inactive) }))
            // CC `:101-103`.
            #(warning.map(|warning| element! { Text(content: warning, color: if selected { theme.warning } else { theme.inactive }) }))
        }}.into_any()
    };

    // CC `:53-64` `renderCreateNewOption`, wrapped in a bare `<Box>` when there
    // are no agents (`:252`) and in `<Box marginBottom={1}>` otherwise (`:295`).
    let create_row = |margin_bottom: u32| {
        has_create.then(|| element! { View(flex_direction: FlexDirection::Row, margin_bottom: margin_bottom) {
            // CC `AgentsList.tsx:57` `` `${figures.pointer} ` ``.
            Text(content: if create_selected.get() { format!("{} Create new agent", crate::constants::figures::get().pointer) } else { "  Create new agent".to_string() }, color: create_selected.get().then_some(theme.suggestion))
        }})
    };
    let non_builtin_count = sorted
        .iter()
        .filter(|agent| agent.display_source != AgentDisplaySource::BuiltIn)
        .count();
    let has_no_agents = sorted.is_empty()
        || (source != AgentsListSource::Source(AgentDisplaySource::BuiltIn)
            && non_builtin_count == 0);
    let subtitle = if has_no_agents {
        "No agents found".to_string()
    } else {
        format!(
            "{} agents",
            sorted
                .iter()
                .filter(|agent| agent.overridden_by.is_none())
                .count()
        )
    };
    let last_change = props.changes.last().cloned();

    // CC `:197-210` `renderBuiltInAgentsSection`: a bold `dimColor` title
    // (ThemedText's inactive) over the built-in rows, indented by two.
    let builtin_rows = || {
        sorted
            .iter()
            .filter(|agent| agent.display_source == AgentDisplaySource::BuiltIn)
            .map(&render_agent)
            .collect::<Vec<_>>()
    };
    let builtin_section = || {
        element! { View(flex_direction: FlexDirection::Column, margin_bottom: 1u32, padding_left: 2u32) {
            Text(content: "Built-in (always available):", weight: Weight::Bold, color: theme.inactive)
            #(builtin_rows())
        }}
        .into_any()
    };
    let has_builtin = sorted
        .iter()
        .any(|agent| agent.display_source == AgentDisplaySource::BuiltIn);

    let body: AnyElement<'static> = if has_no_agents {
        // CC `:239-280`.
        element! { View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            #(create_row(0))
            Text(content: "No agents found. Create specialized subagents that Claude can delegate to.", color: theme.inactive)
            Text(content: "Each subagent has its own context window, custom system prompt, and specific tools.", color: theme.inactive)
            Text(content: "Try creating: Code Reviewer, Code Simplifier, Security Reviewer, Tech Lead, or UX Reviewer.", color: theme.inactive)
            // CC `:267-270`: a fragment, so the Divider and the section are
            // two children of this `gap={1}` column.
            #((source != AgentsListSource::Source(AgentDisplaySource::BuiltIn) && has_builtin).then(|| element! { Divider() }))
            #((source != AgentsListSource::Source(AgentDisplaySource::BuiltIn) && has_builtin).then(builtin_section))
        }}.into_any()
    } else if source == AgentsListSource::All {
        // CC `:296-316`: every non-built-in group through `renderAgentGroup`
        // (`:212-230`: the title row indented by two, a bold `dimColor` title
        // and a `dimColor` folder path, then the unindented rows), then the
        // built-in block.
        let groups = GROUP_ORDER
            .into_iter()
            .filter(|group| *group != AgentDisplaySource::BuiltIn)
            .filter_map(|group| {
                let agents = sorted
                    .iter()
                    .filter(|agent| agent.display_source == group)
                    .collect::<Vec<_>>();
                let path = agents
                    .first()?
                    .agent
                    .base_dir
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .filter(|path| !path.is_empty());
                let rows = agents.into_iter().map(&render_agent).collect::<Vec<_>>();
                Some(element! { View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                    View(padding_left: 2u32) {
                        Text(content: group.label(), weight: Weight::Bold, color: theme.inactive)
                        #(path.map(|path| element! { Text(content: format!(" ({path})"), color: theme.inactive) }))
                    }
                    #(rows)
                }})
            })
            .collect::<Vec<_>>();
        let mut builtin_title = StyledSegment::new("Built-in agents");
        builtin_title.styles.bold = Some(true);
        element! { View(flex_direction: FlexDirection::Column) {
            #(create_row(1))
            #(groups)
            // CC `:306-313`: `<Text dimColor><Text bold>Built-in agents</Text>
            // (always available)</Text>`.
            #(has_builtin.then(|| element! { View(flex_direction: FlexDirection::Column, margin_bottom: 1u32, padding_left: 2u32) {
                Text(segments: Some(vec![builtin_title, StyledSegment::new(" (always available)")]), color: theme.inactive)
                #(builtin_rows())
            }}))
        }}
        .into_any()
    } else if source == AgentsListSource::Source(AgentDisplaySource::BuiltIn) {
        // CC `:317-324`.
        let rows = sorted.iter().map(&render_agent).collect::<Vec<_>>();
        element! { View(flex_direction: FlexDirection::Column) {
            #(create_row(1))
            Text(content: "Built-in agents are provided by default and cannot be modified.", color: theme.inactive, italic: true)
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                #(rows)
            }
        }}.into_any()
    } else {
        // CC `:325-336`: the source's own agents, then the built-in section
        // after a divider.
        let rows = sorted
            .iter()
            .filter(|agent| agent.display_source != AgentDisplaySource::BuiltIn)
            .map(&render_agent)
            .collect::<Vec<_>>();
        element! { View(flex_direction: FlexDirection::Column) {
            #(create_row(1))
            #(rows)
            #(has_builtin.then(|| element! { View(flex_direction: FlexDirection::Column) {
                Divider()
                #(Some(builtin_section()))
            }}))
        }}
        .into_any()
    };

    element! {
        Dialog(
            title: source_title(source).to_string(), subtitle: Some(subtitle), hide_input_guide: true,
            on_cancel: move |_| pending_action.set(Some(ListAction::Back)),
        ) {
            // CC `:284-288`, only in the non-empty return: `<Text dimColor>`
            // around a change message that carries `chalk.bold` (an
            // `Ansi` keeps it; `Text` would strip it).
            #(last_change.filter(|_| !has_no_agents).map(|change| element! { View(margin_top: 1u32) { Ansi(content: change, color: Some(theme.inactive)) } }))
            #(vec![body])
        }
    }
}
