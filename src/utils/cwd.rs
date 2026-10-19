//! The working directory as an agent or the main thread sees it.
//!
//! Maps to: CC `utils/cwd.ts:1-32`.
//!
//! CC keeps an agent's own directory in an `AsyncLocalStorage` that follows
//! every async continuation of the function it wraps; the Rust equivalent is a
//! `tokio::task_local!` key scoped over the agent's future. Outside a scope the
//! global `bootstrap::state` cwd is the answer.
//!
//! The two CC callers enter it: `AgentTool.call` (`AgentTool.tsx:913-917`
//! `wrapWithCwd`, ported as `tools/agent_tool/mod.rs#wrap_with_cwd`) and
//! `resumeAgentBackground` (`resumeAgent.ts:227-228`).
//!
//! The agent cwd registry at the end of this file is Rust-only: it records,
//! per agent id, the override that agent is expected to run under, so tool
//! execution can tell a task-local lost at a thread/runtime/task boundary from
//! one that was never there. It lives here because it describes the same
//! override this module carries; nothing reads it as a working directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

tokio::task_local! {
    /// Maps to: CC `utils/cwd.ts:4` `cwdOverrideStorage`
    /// (`new AsyncLocalStorage<string>()`). The value is stored as given: no
    /// realpath, no NFC.
    pub(crate) static CWD_OVERRIDE: PathBuf;
}

/// Run a future with an overridden working directory for its async context.
/// All calls to [`pwd`]/[`get_cwd`] within it return the overridden cwd
/// instead of the global one, so concurrent agents each see their own working
/// directory without affecting each other. A nested scope shadows the outer
/// one.
///
/// Carrier difference (PORTING.md § "Node-async → tokio" A5):
/// `AsyncLocalStorage` reaches every continuation, but a task-local does not
/// cross a thread or runtime boundary (`std::thread::spawn`, a fresh runtime,
/// `spawn_blocking`, `Handle::spawn`). Those boundaries capture the override
/// on the spawning side and re-enter it inside through
/// `utils::process_runtime::AsyncContextSnapshot`, which carries it together
/// with the teammate and agent contexts.
///
/// Returns the scoped future itself rather than an `async fn` wrapper around
/// it, so wrapping an agent's whole lifecycle does not add a second copy of
/// that state machine.
///
/// Maps to: CC `utils/cwd.ts:6-14` `runWithCwdOverride`.
pub fn run_with_cwd_override<F>(
    cwd: PathBuf,
    future: F,
) -> impl std::future::Future<Output = F::Output>
where
    F: std::future::Future,
{
    CWD_OVERRIDE.scope(cwd, future)
}

/// Get the current working directory.
///
/// Maps to: CC `utils/cwd.ts:16-21` `pwd` —
/// `cwdOverrideStorage.getStore() ?? getCwdState()`.
pub fn pwd() -> PathBuf {
    CWD_OVERRIDE
        .try_with(PathBuf::clone)
        .unwrap_or_else(|_| crate::bootstrap::state::get_cwd_state())
}

/// Get the current working directory or the original working directory if the
/// current one is not available.
///
/// Maps to: CC `utils/cwd.ts:23-32` `getCwd`. CC wraps `pwd()` in a try/catch
/// that falls back to `getOriginalCwd()`; neither `getStore()` nor
/// `getCwdState()` can throw, and in Rust neither the task-local read nor the
/// state read has a failing path, so the fallback has nothing to catch.
pub fn get_cwd() -> PathBuf {
    pwd()
}

/// The cwd override each running agent is expected to see, keyed by agent id.
///
/// Rust-only, with no CC counterpart. CC has one carrier for an agent's
/// directory, ALS, and nothing to compare it with; here the carrier is the
/// [`CWD_OVERRIDE`] task-local, which a thread/runtime/task boundary that does
/// not go through `process_runtime::AsyncContextSnapshot` silently drops
/// (PORTING.md § "Node-async → tokio" A5). This table is a second, independent
/// record of where each agent should be, kept only so tool execution can
/// detect such a drop
/// (`services/tools/tool_execution.rs#cwd_override_missing_from_task_local`).
/// No working directory is ever read from it.
///
/// Each live registration of agent X expects X's own override — the
/// `cwdOverridePath` that CC's two `runWithCwdOverride` callers enter
/// (`AgentTool.tsx:913-917` `cwd ?? worktreePath`, applied when JS-truthy;
/// `resumeAgent.ts:227-231` the restored worktree path) — or, when X has
/// none, what the registry answers for the agent that derived X, which is
/// what ALS hands X in CC: a nested AgentTool agent, a SkillTool fork, an
/// agent hook, a forked agent and an in-process teammate all run inside the
/// deriving agent's continuation. The main thread has no expected value, so
/// an agent without its own override derived from it expects nothing.
///
/// One id can have more than one live registration when a run of that id
/// starts while an earlier one is still unwinding: an agent stopped by
/// `kill_async_agent` and resumed by SendMessage before its old `run_agent`
/// has returned, or an in-process teammate respawned under the same
/// `name@team`. The two runs need not expect the same directory, and a tool
/// use carries only the id, not which run it belongs to. So every
/// registration keeps its own expectation, `None` included, and the registry
/// answers only while they all agree on a directory; otherwise it answers
/// nothing and that id goes unchecked rather than checked against the other
/// run's directory.
static AGENT_CWD_REGISTRY: LazyLock<Mutex<AgentCwdRegistry>> =
    LazyLock::new(|| Mutex::new(AgentCwdRegistry::default()));

#[derive(Default)]
struct AgentCwdRegistry {
    /// The source of [`AgentCwdRegistration::holder`].
    next_holder: u64,
    /// The live registrations of each agent id: the holder and the override
    /// it expects (`None`: no expectation).
    agents: HashMap<String, Vec<(u64, Option<PathBuf>)>>,
}

impl AgentCwdRegistry {
    /// The expectation every live registration of `agent_id` shares, when
    /// there is one: no registration, a registration without an expectation,
    /// or two that differ all yield `None`.
    fn undisputed(&self, agent_id: &str) -> Option<&PathBuf> {
        let mut expectations = self
            .agents
            .get(agent_id)?
            .iter()
            .map(|(_, expected)| expected.as_ref());
        let first = expectations.next()??;
        expectations
            .all(|expected| expected == Some(first))
            .then_some(first)
    }
}

fn agent_cwd_registry() -> std::sync::MutexGuard<'static, AgentCwdRegistry> {
    // Every critical section here is panic-free; recovering a poisoned lock
    // keeps a guard dropped during unwinding from panicking again.
    AGENT_CWD_REGISTRY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// One registration of an agent in the agent cwd registry, held for as long
/// as that run of the agent executes. Dropping it removes this registration
/// alone, whether the run returned, panicked or had its future dropped
/// (aborted).
#[must_use = "the registration is released as soon as the guard is dropped"]
pub(crate) struct AgentCwdRegistration {
    agent_id: String,
    holder: u64,
}

impl Drop for AgentCwdRegistration {
    fn drop(&mut self) {
        let mut registry = agent_cwd_registry();
        if let Some(holders) = registry.agents.get_mut(&self.agent_id) {
            holders.retain(|(holder, _)| *holder != self.holder);
            if holders.is_empty() {
                registry.agents.remove(&self.agent_id);
            }
        }
    }
}

/// Registers one run of `agent_id`, expecting `own` unless it is absent or
/// empty (CC's `cwdOverridePath ? … : fn()` truthiness), else what the
/// registry answers for `parent_agent_id` — the agent id on the context the
/// agent is derived from — at this moment, else nothing. A run without an
/// expectation is registered all the same: while it lives, another run of
/// the same id must not be checked against a directory this one may not be
/// in.
///
/// Called where the run is derived, while the deriving agent is still
/// registered, and the guard lives until the run ends. AgentTool's sync
/// branch, its background launch and the backgrounded continuation
/// (`tools/agent_tool/mod.rs`) and resume
/// (`tools/agent_tool/resume_agent.rs#resume_agent_background`) register
/// before any `Handle::spawn`, as CC's ALS is captured at the `void`, and
/// hand the guard to `run_agent` (`RunAgentInput::cwd_registration`), which
/// registers the run itself when handed none (SkillTool forks and each
/// in-process teammate turn, both on the deriving agent's own chain). The
/// others: `utils/forked_agent.rs#run_forked_agent_with_deps`,
/// `utils/hooks/exec_agent_hook.rs` and, for an in-process teammate's
/// lifetime identity, `utils/swarm/in_process_runner.rs#start_in_process_teammate`.
pub(crate) fn register_agent_cwd(
    agent_id: &str,
    own: Option<&Path>,
    parent_agent_id: Option<&str>,
) -> AgentCwdRegistration {
    let mut registry = agent_cwd_registry();
    let expected = match own.filter(|path| !path.as_os_str().is_empty()) {
        Some(path) => Some(path.to_path_buf()),
        None => parent_agent_id
            .and_then(|parent| registry.undisputed(parent))
            .cloned(),
    };
    let holder = registry.next_holder;
    registry.next_holder += 1;
    registry
        .agents
        .entry(agent_id.to_string())
        .or_default()
        .push((holder, expected));
    AgentCwdRegistration {
        agent_id: agent_id.to_string(),
        holder,
    }
}

/// The override `agent_id` is expected to run under: the expectation all its
/// live registrations share, `None` when it has none or they disagree.
pub(crate) fn registered_agent_cwd(agent_id: &str) -> Option<PathBuf> {
    agent_cwd_registry().undisputed(agent_id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    /// CC `cwd.ts:19-21`: `cwdOverrideStorage.getStore() ?? getCwdState()`.
    /// The cwd state and the original cwd differ here, so the fallback is
    /// shown to read the former. The lock guard lives in this synchronous
    /// body; only the scoped futures run on the runtime.
    #[test]
    fn get_cwd_matches_official_override_nesting_and_cwd_state_fallback() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/sub");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        let seen = runtime.block_on(run_with_cwd_override(
            PathBuf::from("/worktrees/outer"),
            async {
                let outer = get_cwd();
                // The override is kept verbatim (CC `cwd.ts:13`): an NFD
                // spelling stays NFD, unlike `setCwdState`.
                let inner =
                    run_with_cwd_override(PathBuf::from("/worktrees/cafe\u{0301}"), async {
                        tokio::task::yield_now().await;
                        get_cwd()
                    })
                    .await;
                (outer, inner, get_cwd())
            },
        ));

        assert_eq!(
            (seen, get_cwd()),
            (
                (
                    PathBuf::from("/worktrees/outer"),
                    PathBuf::from("/worktrees/cafe\u{0301}"),
                    PathBuf::from("/worktrees/outer"),
                ),
                PathBuf::from("/projects/original/sub"),
            )
        );
    }

    fn unique_agent_id(label: &str) -> String {
        format!("{label}-{}", uuid::Uuid::new_v4().simple())
    }

    /// An agent's expectation is its own override when it has one (CC
    /// `cwdOverridePath ? runWithCwdOverride(...) : fn()`, so an empty path
    /// is none), otherwise the expectation of the agent it is derived from
    /// (ALS inheritance). An agent with neither — one derived from the main
    /// thread, or from an agent the registry does not know — expects nothing.
    #[test]
    fn agent_cwd_registry_records_own_override_or_the_deriving_agents() {
        let parent = unique_agent_id("parent");
        let [nested, own, empty_own, from_main, unknown_parent] =
            ["nested", "own", "empty-own", "from-main", "unknown-parent"].map(unique_agent_id);
        let parent_cwd = PathBuf::from("/worktrees/parent");
        let own_cwd = PathBuf::from("/worktrees/own");

        let _registrations = [
            register_agent_cwd(&parent, Some(&parent_cwd), None),
            register_agent_cwd(&nested, None, Some(&parent)),
            register_agent_cwd(&own, Some(&own_cwd), Some(&parent)),
            register_agent_cwd(&empty_own, Some(Path::new("")), Some(&parent)),
            register_agent_cwd(&from_main, None, None),
            register_agent_cwd(&unknown_parent, None, Some(&unique_agent_id("ghost"))),
        ];

        assert_eq!(
            [
                &parent,
                &nested,
                &own,
                &empty_own,
                &from_main,
                &unknown_parent
            ]
            .map(|id| registered_agent_cwd(id)),
            [
                Some(parent_cwd.clone()),
                Some(parent_cwd.clone()),
                Some(own_cwd),
                Some(parent_cwd),
                None,
                None,
            ]
        );
    }

    /// Two live runs of one id — a killed agent resumed before its old run
    /// has unwound, a teammate respawned under the same `name@team` — keep
    /// separate expectations. While they disagree, or one of them expects
    /// nothing, the id answers nothing, and an agent derived from it in that
    /// window inherits nothing; each release removes only its own
    /// expectation, so what is left decides the answer from then on. The
    /// derived agent keeps what it inherited at registration, as ALS hands a
    /// value over at derivation.
    #[test]
    fn agent_cwd_registrations_of_one_id_that_disagree_answer_nothing() {
        let [resumed, derived, respawned] =
            ["resumed", "derived", "respawned"].map(unique_agent_id);
        let old_cwd = PathBuf::from("/worktrees/old-run");
        let new_cwd = PathBuf::from("/worktrees/new-run");

        // The old run expects a directory; the new run has no override of
        // its own and was derived from the main thread.
        let old_run = register_agent_cwd(&resumed, Some(&old_cwd), None);
        let new_run = register_agent_cwd(&resumed, None, None);
        let while_overlapping = registered_agent_cwd(&resumed);
        let _derived_run = register_agent_cwd(&derived, None, Some(&resumed));
        let derived_while_overlapping = registered_agent_cwd(&derived);
        drop(old_run);
        let after_the_old_run = registered_agent_cwd(&resumed);
        drop(new_run);

        // Two directories: the new one replaces nothing, and releasing it
        // leaves the old run's answer.
        let first = register_agent_cwd(&respawned, Some(&old_cwd), None);
        let second = register_agent_cwd(&respawned, Some(&new_cwd), None);
        let while_disagreeing = registered_agent_cwd(&respawned);
        drop(second);
        let after_the_second = registered_agent_cwd(&respawned);
        drop(first);

        assert_eq!(
            (
                while_overlapping,
                derived_while_overlapping,
                after_the_old_run,
                registered_agent_cwd(&derived),
                while_disagreeing,
                after_the_second,
                [&resumed, &respawned].map(|id| registered_agent_cwd(id)),
            ),
            (None, None, None, None, None, Some(old_cwd), [None, None])
        );
    }

    /// Two live runs of one id that expect the same directory answer it
    /// until the last of them is released. Runs of one id overlap only as in
    /// [`agent_cwd_registrations_of_one_id_that_disagree_answer_nothing`]: a
    /// backgrounded foreground run and its continuation follow each other,
    /// the first released when `run_agent` returns the backgrounded outcome.
    #[test]
    fn agent_cwd_registration_lasts_until_its_last_holder_is_dropped() {
        let agent = unique_agent_id("overlapping");
        let cwd = PathBuf::from("/worktrees/overlapping");
        let unwinding = register_agent_cwd(&agent, Some(&cwd), None);
        let starting = register_agent_cwd(&agent, Some(&cwd), None);

        drop(unwinding);
        let while_one_is_left = registered_agent_cwd(&agent);
        drop(starting);

        assert_eq!(
            (while_one_is_left, registered_agent_cwd(&agent)),
            (Some(cwd), None)
        );
    }

    /// The entry goes when the agent's execution unwinds or its future is
    /// dropped by an abort, not only when it returns.
    #[test]
    fn agent_cwd_registration_is_released_by_a_panic_and_by_an_abort() {
        let panicked = unique_agent_id("panicked");
        let aborted = unique_agent_id("aborted");
        let cwd = PathBuf::from("/worktrees/released");

        let unwound = std::panic::catch_unwind(|| {
            let _registration = register_agent_cwd(&panicked, Some(&cwd), None);
            panic!("agent run panicked");
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (while_running, after_abort) = runtime.block_on(async {
            let (registered_tx, registered_rx) = tokio::sync::oneshot::channel();
            let task = tokio::spawn({
                let (aborted, cwd) = (aborted.clone(), cwd.clone());
                async move {
                    let _registration = register_agent_cwd(&aborted, Some(&cwd), None);
                    let _ = registered_tx.send(());
                    std::future::pending::<()>().await;
                }
            });
            registered_rx.await.unwrap();
            let while_running = registered_agent_cwd(&aborted);
            task.abort();
            let joined = task.await;
            (
                while_running,
                (
                    joined.is_err_and(|error| error.is_cancelled()),
                    registered_agent_cwd(&aborted),
                ),
            )
        });

        assert_eq!(
            (
                unwound.is_err(),
                registered_agent_cwd(&panicked),
                while_running,
                after_abort
            ),
            (true, None, Some(cwd), (true, None))
        );
    }
}
