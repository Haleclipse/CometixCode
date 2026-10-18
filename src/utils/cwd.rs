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

use std::path::PathBuf;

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
}
