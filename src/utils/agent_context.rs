//! Agent context for analytics attribution across concurrent in-process agents.
//!
//! Maps to: CC `utils/agentContext.ts`.
//!
//! Claude Code uses `AsyncLocalStorage`; Cometix uses `tokio::task_local!` so
//! backgrounded/concurrent agents keep isolated identity without mutating a
//! shared AppState slot. The task-local does not cross a thread, runtime or
//! `Handle::spawn` boundary by itself; the boundaries CC's store reaches are
//! carried by `utils::process_runtime::AsyncContextSnapshot`.

use crate::utils::agent_swarms_enabled::is_agent_swarms_enabled;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Maps to: CC `agentContext.ts#SubagentContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentContext {
    pub agent_id: String,
    pub parent_session_id: Option<String>,
    pub subagent_name: Option<String>,
    pub is_built_in: Option<bool>,
    pub invoking_request_id: Option<String>,
    pub invocation_kind: Option<InvocationKind>,
    pub invocation_emitted: bool,
}

/// Maps to: CC `agentContext.ts#TeammateAgentContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeammateAgentContext {
    pub agent_id: String,
    pub agent_name: String,
    pub team_name: String,
    pub agent_color: Option<String>,
    pub plan_mode_required: bool,
    pub parent_session_id: String,
    pub is_team_lead: bool,
    pub invoking_request_id: Option<String>,
    pub invocation_kind: Option<InvocationKind>,
    pub invocation_emitted: bool,
}

/// Maps to: CC `invocationKind` on agent contexts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvocationKind {
    Spawn,
    Resume,
}

impl InvocationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Resume => "resume",
        }
    }
}

/// Maps to: CC `agentContext.ts#AgentContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentContext {
    Subagent(SubagentContext),
    Teammate(TeammateAgentContext),
}

impl AgentContext {
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Subagent(context) => context.agent_id.as_str(),
            Self::Teammate(context) => context.agent_id.as_str(),
        }
    }

    fn invoking_request_id(&self) -> Option<&str> {
        match self {
            Self::Subagent(context) => context.invoking_request_id.as_deref(),
            Self::Teammate(context) => context.invoking_request_id.as_deref(),
        }
    }

    fn invocation_kind(&self) -> Option<InvocationKind> {
        match self {
            Self::Subagent(context) => context.invocation_kind,
            Self::Teammate(context) => context.invocation_kind,
        }
    }

    fn invocation_emitted(&self) -> bool {
        match self {
            Self::Subagent(context) => context.invocation_emitted,
            Self::Teammate(context) => context.invocation_emitted,
        }
    }

    fn mark_invocation_emitted(&mut self) {
        match self {
            Self::Subagent(context) => context.invocation_emitted = true,
            Self::Teammate(context) => context.invocation_emitted = true,
        }
    }
}

/// One CC agent-context object, as the store of [`AGENT_CONTEXT`] holds it.
///
/// Rust-only handle for JS object identity. CC mutates the stored object in
/// place (`consumeInvokingRequestId` sets `invocationEmitted`,
/// `agentContext.ts:173`) and hands the SAME object to every
/// `runWithAgentContext` that must share that flag: the sync AgentTool run
/// and its backgrounded continuation (`AgentTool.tsx:1065`/`:1214`), every
/// iteration of an in-process teammate (`inProcessRunner.ts:909`/`:1161`).
/// Cloning the handle shares the object; converting an [`AgentContext`] into
/// it makes a new one, which is what a fresh object literal is in CC.
#[derive(Clone, Debug)]
pub struct SharedAgentContext(Arc<Mutex<AgentContext>>);

impl From<AgentContext> for SharedAgentContext {
    fn from(context: AgentContext) -> Self {
        Self(Arc::new(Mutex::new(context)))
    }
}

impl SharedAgentContext {
    fn lock(&self) -> MutexGuard<'_, AgentContext> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether two handles are the same CC object (`===`).
    #[cfg(test)]
    pub(crate) fn is_same_object(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

tokio::task_local! {
    /// Maps to: CC `agentContext.ts:93` `agentContextStorage`
    /// (`new AsyncLocalStorage<AgentContext>()`).
    ///
    /// The store is one shared object, not a copy per scope (see
    /// [`SharedAgentContext`]); a scope re-entered on the far side of a thread
    /// boundary (`AsyncContextSnapshot`) carries the same handle, so a flag
    /// flipped in a query actor or tool worker is seen by the rest of the
    /// agent.
    pub(crate) static AGENT_CONTEXT: SharedAgentContext;
}

/// Maps to: CC `agentContext.ts#getAgentContext`.
pub fn get_agent_context() -> Option<AgentContext> {
    AGENT_CONTEXT.try_with(|store| store.lock().clone()).ok()
}

/// Maps to: CC `agentContext.ts#runWithAgentContext` for async work.
///
/// `context` is either a new object (an [`AgentContext`]) or an existing one
/// (an [`SharedAgentContext`] clone). Like CC's `agentContextStorage.run(context,
/// fn)`, `f` is called right away and its future runs inside the scope; the
/// scoped future is returned as is, so wrapping an agent's lifecycle does not
/// hold a second copy of it.
pub fn run_with_agent_context<C, F, Fut, T>(
    context: C,
    f: F,
) -> impl std::future::Future<Output = T>
where
    C: Into<SharedAgentContext>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    AGENT_CONTEXT.scope(context.into(), f())
}

/// Maps to: CC `agentContext.ts#isSubagentContext`.
pub fn is_subagent_context(context: Option<&AgentContext>) -> bool {
    matches!(context, Some(AgentContext::Subagent(_)))
}

/// Maps to: CC `agentContext.ts#isTeammateAgentContext`.
pub fn is_teammate_agent_context(context: Option<&AgentContext>) -> bool {
    if !is_agent_swarms_enabled() {
        return false;
    }
    matches!(context, Some(AgentContext::Teammate(_)))
}

/// Maps to: CC `agentContext.ts#getSubagentLogName`.
///
/// Built-in names are returned as-is; custom agents collapse to `user-defined`.
pub fn get_subagent_log_name() -> Option<String> {
    let AgentContext::Subagent(context) = get_agent_context()? else {
        return None;
    };
    let name = context.subagent_name.filter(|value| !value.is_empty())?;
    if context.is_built_in.unwrap_or(false) {
        Some(name)
    } else {
        Some("user-defined".to_string())
    }
}

/// Maps to: CC `agentContext.ts#consumeInvokingRequestId`.
pub fn consume_invoking_request_id() -> Option<(String, Option<InvocationKind>)> {
    AGENT_CONTEXT
        .try_with(|store| {
            let mut context = store.lock();
            let Some(request_id) = context.invoking_request_id().map(ToOwned::to_owned) else {
                return None;
            };
            if context.invocation_emitted() {
                return None;
            }
            let kind = context.invocation_kind();
            context.mark_invocation_emitted();
            Some((request_id, kind))
        })
        .ok()
        .flatten()
}

/// Helper for AgentTool/resume spawn contexts (CC inline object literals).
pub fn subagent_spawn_context(
    agent_id: impl Into<String>,
    subagent_name: impl Into<String>,
    is_built_in: bool,
    invoking_request_id: Option<String>,
) -> AgentContext {
    AgentContext::Subagent(SubagentContext {
        agent_id: agent_id.into(),
        parent_session_id: crate::utils::teammate::get_parent_session_id(),
        subagent_name: Some(subagent_name.into()),
        is_built_in: Some(is_built_in),
        invoking_request_id,
        invocation_kind: Some(InvocationKind::Spawn),
        invocation_emitted: false,
    })
}

/// Helper for resumeAgentBackground spawn contexts.
pub fn subagent_resume_context(
    agent_id: impl Into<String>,
    subagent_name: impl Into<String>,
    is_built_in: bool,
    invoking_request_id: Option<String>,
) -> AgentContext {
    AgentContext::Subagent(SubagentContext {
        agent_id: agent_id.into(),
        parent_session_id: crate::utils::teammate::get_parent_session_id(),
        subagent_name: Some(subagent_name.into()),
        is_built_in: Some(is_built_in),
        invoking_request_id,
        invocation_kind: Some(InvocationKind::Resume),
        invocation_emitted: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_with_agent_context_isolates_task_local_store() {
        let outer = subagent_spawn_context("agent-outer", "Explore", true, None);
        run_with_agent_context(outer.clone(), || async {
            assert_eq!(
                get_agent_context().as_ref().map(AgentContext::agent_id),
                Some("agent-outer")
            );
            assert_eq!(get_subagent_log_name().as_deref(), Some("Explore"));

            let inner = subagent_spawn_context("agent-inner", "reviewer", false, None);
            run_with_agent_context(inner, || async {
                assert_eq!(
                    get_agent_context().as_ref().map(AgentContext::agent_id),
                    Some("agent-inner")
                );
                assert_eq!(get_subagent_log_name().as_deref(), Some("user-defined"));
            })
            .await;

            assert_eq!(
                get_agent_context().as_ref().map(AgentContext::agent_id),
                Some("agent-outer")
            );
        })
        .await;

        assert!(get_agent_context().is_none());
    }

    /// CC passes one object to several `runWithAgentContext` calls — the sync
    /// AgentTool run and its continuation (`AgentTool.tsx:1065`/`:1214`), a
    /// teammate's iterations (`inProcessRunner.ts:909`/`:1161`) — and the
    /// `invocationEmitted` flip in one is seen by the next. A new object from
    /// the same fields starts unconsumed.
    #[tokio::test]
    async fn one_context_object_entered_twice_consumes_its_invocation_once() {
        let fields = subagent_spawn_context(
            "agent-shared",
            "Explore",
            true,
            Some("req_shared".to_string()),
        );
        let store = SharedAgentContext::from(fields.clone());

        let first =
            run_with_agent_context(store.clone(), || async { consume_invoking_request_id() }).await;
        let second =
            run_with_agent_context(store.clone(), || async { consume_invoking_request_id() }).await;
        let fresh =
            run_with_agent_context(fields, || async { consume_invoking_request_id() }).await;

        assert_eq!(
            first,
            Some(("req_shared".to_string(), Some(InvocationKind::Spawn)))
        );
        assert_eq!(second, None);
        assert_eq!(
            fresh,
            Some(("req_shared".to_string(), Some(InvocationKind::Spawn)))
        );
    }

    #[tokio::test]
    async fn consume_invoking_request_id_is_once_per_invocation() {
        let context =
            subagent_spawn_context("agent-1", "Explore", true, Some("req_spawn".to_string()));
        run_with_agent_context(context, || async {
            let first = consume_invoking_request_id();
            assert_eq!(
                first,
                Some(("req_spawn".to_string(), Some(InvocationKind::Spawn)))
            );
            assert!(consume_invoking_request_id().is_none());
        })
        .await;
    }
}
