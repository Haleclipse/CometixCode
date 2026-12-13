//! Maps to: CC `hooks/useSwarmInitialization.ts`.
//!
//! Swarm initialization at REPL mount: a teammate's hooks and context.

use std::sync::Arc;

use iocraft::prelude::*;

use crate::types::message::Message;

/// Maps to: CC `useSwarmInitialization.ts:30-81`.
///
/// `first_message_team_info` is `initialMessages[0].teamName` / `.agentName`
/// (`:40-48`): the Rust `Message` carries no transcript stamp, so the resume
/// load hands the first entry's pair beside the messages
/// (`ProcessedResume::first_message_team_info`). It changes only with the
/// messages it was read from.
pub fn use_swarm_initialization(
    hooks: &mut Hooks,
    initial_messages: Option<&Arc<Vec<Message>>>,
    first_message_team_info: &crate::utils::session_storage::TeamInfo,
    enabled: bool,
) {
    let store = crate::state::app_state::use_set_app_state(hooks);
    // `[setAppState, initialMessages, enabled]`: the store handle is stable,
    // and the messages count by identity, as React compares them.
    let initial_messages_identity = initial_messages.map(|messages| Arc::as_ptr(messages) as usize);
    // `teamName && agentName` (`:50`): JS truthiness, so an empty string is
    // no name.
    let resumed_teammate = first_message_team_info
        .team_name
        .clone()
        .filter(|name| !name.is_empty())
        .zip(
            first_message_team_info
                .agent_name
                .clone()
                .filter(|name| !name.is_empty()),
        );
    hooks.use_effect(
        move || {
            if !enabled {
                return;
            }
            if !crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
                return;
            }
            // `:50-64`: a resumed agent session sets its team context from
            // the stored names, then its hooks with the id the team file
            // lists for that name.
            if let Some((team_name, agent_name)) = resumed_teammate.as_ref() {
                crate::utils::swarm::reconnection::initialize_teammate_context_from_session(
                    &store, team_name, agent_name,
                );
                let member_agent_id = crate::utils::swarm::team_helpers::read_team_file(team_name)
                    .and_then(|team_file| {
                        team_file
                            .members
                            .into_iter()
                            .find(|member| &member.name == agent_name)
                            .map(|member| member.agent_id)
                    });
                if let Some(agent_id) = member_agent_id {
                    crate::utils::swarm::teammate_init::initialize_teammate_hooks(
                        &store,
                        &crate::bootstrap::state::get_session_id(),
                        team_name,
                        &agent_id,
                        agent_name,
                    );
                }
                return;
            }
            // `:66-78`: fresh spawn or standalone session. The team context
            // itself belongs to the initial state (CC `main.tsx:4155-4162`
            // `computeInitialTeamContext`, `utils/swarm/reconnection.rs`), so
            // only the hooks are set up here.
            let Some(context) = crate::utils::teammate::get_dynamic_team_context() else {
                return;
            };
            if !context.team_name.is_empty()
                && !context.agent_id.is_empty()
                && !context.agent_name.is_empty()
            {
                crate::utils::swarm::teammate_init::initialize_teammate_hooks(
                    &store,
                    &crate::bootstrap::state::get_session_id(),
                    &context.team_name,
                    &context.agent_id,
                    &context.agent_name,
                );
            }
        },
        (initial_messages_identity, enabled),
    );
}
