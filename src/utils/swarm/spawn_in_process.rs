//! In-process teammate spawning.
//!
//! Maps to: CC `utils/swarm/spawnInProcess.ts`.
//!
//! This module creates the official teammate identity/context and registers an
//! `InProcessTeammateTaskState`. It intentionally does **not** execute the
//! teammate loop; CC delegates that to `utils/swarm/inProcessRunner.ts` via
//! `startInProcessTeammate(...)`, which is still a separate parity slice.

use crate::tasks::in_process_teammate_task::{
    InProcessTeammateTaskState, RegisterInProcessTeammateParams, TeammateIdentity,
    register_in_process_teammate_task,
};
use crate::tool::AbortController;
use crate::types::permissions::PermissionMode;
use crate::utils::agent_id::format_agent_id;
use crate::utils::teammate_context::{CreateTeammateContextConfig, create_teammate_context};

/// Maps to: CC `utils/swarm/spawnInProcess.ts#SpawnContext` (`:51-54`).
#[derive(Clone)]
pub struct SpawnContext {
    /// CC `setAppState`.
    pub store: crate::state::store::AppStore,
    pub tool_use_id: Option<String>,
}

/// Maps to: CC `utils/swarm/spawnInProcess.ts#InProcessSpawnConfig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InProcessSpawnConfig {
    pub name: String,
    pub team_name: String,
    pub prompt: String,
    pub color: Option<String>,
    pub plan_mode_required: bool,
    pub model: Option<String>,
}

/// Maps to: CC `utils/swarm/spawnInProcess.ts#InProcessSpawnOutput`.
#[derive(Clone, Debug, PartialEq)]
pub struct InProcessSpawnOutput {
    pub success: bool,
    pub agent_id: String,
    pub task_id: Option<String>,
    pub abort_controller: Option<AbortController>,
    pub teammate_context: Option<crate::utils::teammate_context::TeammateContext>,
    pub task_state: Option<InProcessTeammateTaskState>,
    pub error: Option<String>,
}

/// Source-shaped adapter to the canonical `Task.ts#generateTaskId` owner.
pub fn generate_in_process_teammate_task_id() -> String {
    crate::task::generate_task_id(crate::task::TaskType::InProcessTeammate)
}

fn teammate_description(name: &str, prompt: &str) -> String {
    let prefix = prompt.chars().take(50).collect::<String>();
    let ellipsis = if prompt.chars().count() > 50 {
        "..."
    } else {
        ""
    };
    format!("{name}: {prefix}{ellipsis}")
}

/// Maps to: CC `utils/swarm/spawnInProcess.ts#spawnInProcessTeammate`.
pub async fn spawn_in_process_teammate(
    config: InProcessSpawnConfig,
    context: SpawnContext,
) -> InProcessSpawnOutput {
    let agent_id = format_agent_id(&config.name, &config.team_name);
    let task_id = generate_in_process_teammate_task_id();

    let parent_session_id = crate::bootstrap::state::get_session_id();
    let identity = TeammateIdentity {
        agent_id: agent_id.clone(),
        agent_name: config.name.clone(),
        team_name: config.team_name.clone(),
        color: config.color.clone(),
        plan_mode_required: config.plan_mode_required,
        parent_session_id: parent_session_id.clone(),
    };

    // CC `:120-122` — independent of the leader's query.
    let abort_controller = AbortController::default();
    // CC `:182-186` — on process exit the teammate is aborted; "task state
    // will be updated by the execution loop when it detects abort".
    let unregister_cleanup = {
        let abort_controller = abort_controller.clone();
        std::sync::Arc::new(crate::utils::cleanup_registry::register_cleanup(
            move || {
                let abort_controller = abort_controller.clone();
                async move {
                    abort_controller.abort();
                }
            },
        ))
    };
    let task_state = register_in_process_teammate_task(
        RegisterInProcessTeammateParams {
            task_id: task_id.clone(),
            identity: identity.clone(),
            description: teammate_description(&config.name, &config.prompt),
            prompt: config.prompt.clone(),
            selected_agent: None,
            model: config.model.clone(),
            permission_mode: if config.plan_mode_required {
                PermissionMode::Plan
            } else {
                PermissionMode::Default
            },
            tool_use_id: context.tool_use_id,
            abort_controller: abort_controller.clone(),
            unregister_cleanup: Some(unregister_cleanup),
            // CC `:171-172` — `sample(getSpinnerVerbs())`, `getSpinnerVerbs`
            // reading `getInitialSettings()`.
            spinner_verb: crate::utils::lodash::sample(
                &crate::constants::spinner_verbs::get_spinner_verbs(Some(
                    &crate::utils::settings::get_initial_settings(),
                )),
            )
            .cloned(),
            past_tense_verb: crate::utils::lodash::sample(
                crate::constants::turn_completion_verbs::TURN_COMPLETION_VERBS,
            )
            .map(|verb| verb.to_string()),
        },
        &context.store,
    );

    let teammate_context = create_teammate_context(CreateTeammateContextConfig {
        agent_id: agent_id.clone(),
        agent_name: config.name,
        team_name: config.team_name,
        color: config.color,
        plan_mode_required: config.plan_mode_required,
        parent_session_id,
        abort_controller: abort_controller.clone(),
    });

    InProcessSpawnOutput {
        success: true,
        agent_id,
        task_id: Some(task_id),
        abort_controller: Some(abort_controller),
        teammate_context: Some(teammate_context),
        task_state: Some(task_state),
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_task_id_matches_official_in_process_prefix_shape() {
        let id = generate_in_process_teammate_task_id();
        assert_eq!(id.len(), 9);
        assert!(id.starts_with('t'));
        assert!(
            id[1..]
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        );
    }

    #[tokio::test]
    async fn spawn_in_process_teammate_registers_task_and_context_like_official() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );

        let output = spawn_in_process_teammate(
            InProcessSpawnConfig {
                name: "researcher".to_string(),
                team_name: "alpha".to_string(),
                prompt: "investigate the failing tests and report back with concise findings"
                    .to_string(),
                color: Some("blue".to_string()),
                plan_mode_required: true,
                model: Some("sonnet".to_string()),
            },
            SpawnContext {
                store: store.clone(),
                tool_use_id: Some("toolu_spawn".to_string()),
            },
        )
        .await;

        assert!(output.success);
        assert_eq!(output.agent_id, "researcher@alpha");
        let task_id = output.task_id.clone().unwrap();
        // CC `:191` registers through the spawn context's `setAppState`.
        let task =
            crate::tasks::in_process_teammate_task::get_in_process_teammate_task(&task_id, &store)
                .expect("task registered");
        assert_eq!(task.task_type, "in_process_teammate");
        assert_eq!(task.status, "running");
        assert_eq!(task.identity.agent_id, "researcher@alpha");
        assert_eq!(task.permission_mode, PermissionMode::Plan);
        assert_eq!(task.model.as_deref(), Some("sonnet"));
        assert_eq!(task.tool_use_id.as_deref(), Some("toolu_spawn"));
        assert!(task.description.starts_with("researcher: investigate"));
        assert!(!task.output_file.is_empty());
        // CC `:171-172` — the tree line's two verbs are picked here.
        let spinner_verbs = crate::constants::spinner_verbs::get_spinner_verbs(Some(
            &crate::utils::settings::get_initial_settings(),
        ));
        assert!(
            task.spinner_verb
                .as_ref()
                .is_some_and(|verb| spinner_verbs.contains(verb)),
            "{:?}",
            task.spinner_verb
        );
        assert!(
            task.past_tense_verb.as_deref().is_some_and(|verb| {
                crate::constants::turn_completion_verbs::TURN_COMPLETION_VERBS.contains(&verb)
            }),
            "{:?}",
            task.past_tense_verb
        );

        let teammate_context = output.teammate_context.unwrap();
        assert!(teammate_context.is_in_process);
        assert_eq!(teammate_context.agent_id, "researcher@alpha");
        // CC `:182-186` — the exit cleanup aborts the teammate.
        assert!(task.unregister_cleanup.is_some());
        crate::utils::cleanup_registry::run_cleanup_functions_sync();
        assert!(teammate_context.abort_controller.is_aborted());
        assert!(output.abort_controller.unwrap().is_aborted());
    }
}
