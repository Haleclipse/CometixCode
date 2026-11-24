//! Turn-scoped workload tag.
//!
//! Maps to: CC `utils/workloadContext.ts`. CC keeps the tag in an
//! `AsyncLocalStorage` so the background work a turn starts carries it
//! through every await, isolated from the turn's own continuation; a global
//! slot would be clobbered by the turn's synchronous return path
//! (`workloadContext.ts:9-16`). Outside every `runWithWorkload` the tag is
//! `undefined`: print's `--workload` applies only inside its asks
//! (`print.ts:2146`), not to the requests a session makes between them.
//!
//! Carrier difference (PORTING.md § "Node-async → tokio" A5): a task-local
//! does not cross a thread, runtime or `Handle::spawn` boundary by itself;
//! the boundaries CC's store reaches capture it through
//! `utils::process_runtime::AsyncContextSnapshot`, which carries this store
//! with the others.

/// Maps to: CC `workloadContext.ts:25-26` `WORKLOAD_CRON`. The server accepts
/// only lowercase `[a-z0-9_-]{0,32}` (`:21-24`).
pub const WORKLOAD_CRON: &str = "cron";

tokio::task_local! {
    /// Maps to: CC `workloadContext.ts:28-30` `workloadStorage`
    /// (`new AsyncLocalStorage<{ workload: string | undefined }>()`). A scope
    /// holding `None` is a boundary too: inside it the tag is `undefined`
    /// whatever an outer scope holds.
    pub(crate) static WORKLOAD_STORAGE: Option<String>;
}

/// Maps to: CC `workloadContext.ts:32-34` `getWorkload`.
pub fn get_workload() -> Option<String> {
    WORKLOAD_STORAGE.try_with(Clone::clone).ok().flatten()
}

/// Maps to: CC `workloadContext.ts:53-58` `runWithWorkload`: `f` is called
/// at once inside a new scope, which is always established, `None` included
/// — a pass-through would let a leaked outer tag reach `f` (`:36-51`). As
/// with `workloadStorage.run(…, fn)`, both `f`'s synchronous part and the
/// future it returns run in the scope.
pub fn run_with_workload<F, Fut>(
    workload: Option<String>,
    f: F,
) -> impl std::future::Future<Output = Fut::Output>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future,
{
    let future = WORKLOAD_STORAGE.sync_scope(workload.clone(), f);
    WORKLOAD_STORAGE.scope(workload, future)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `workloadContext.ts:32-58`: no tag outside every scope; a scope
    /// sets it for its future, and a nested `undefined` scope hides an outer
    /// tag rather than passing it through.
    #[tokio::test]
    async fn the_tag_lives_in_its_scope_like_official() {
        assert_eq!(get_workload(), None);
        let seen = run_with_workload(Some(WORKLOAD_CRON.to_string()), || async {
            let outer = get_workload();
            tokio::task::yield_now().await;
            let after_await = get_workload();
            let nested = run_with_workload(None, || async { get_workload() }).await;
            (outer, after_await, nested, get_workload())
        })
        .await;
        assert_eq!(
            seen,
            (
                Some("cron".to_string()),
                Some("cron".to_string()),
                None,
                Some("cron".to_string())
            )
        );
        assert_eq!(get_workload(), None);

        // `fn`'s synchronous part runs in the scope too.
        let synchronous = run_with_workload(Some(WORKLOAD_CRON.to_string()), || {
            let seen = get_workload();
            async move { seen }
        })
        .await;
        assert_eq!(synchronous.as_deref(), Some("cron"));
    }

    /// A bare thread does not see the tag; one entered through
    /// `AsyncContextSnapshot` does, as CC's continuations do, and a captured
    /// `undefined` scope stays a boundary on the far side.
    #[tokio::test]
    async fn the_tag_crosses_a_thread_through_the_context_snapshot() {
        use crate::utils::process_runtime::AsyncContextSnapshot;
        let (bare, carried) = run_with_workload(Some(WORKLOAD_CRON.to_string()), || async {
            let bare = std::thread::spawn(get_workload).join().unwrap();
            let snapshot = AsyncContextSnapshot::capture();
            let carried = std::thread::spawn(move || snapshot.sync_scope(get_workload))
                .join()
                .unwrap();
            (bare, carried)
        })
        .await;
        assert_eq!(bare, None);
        assert_eq!(carried.as_deref(), Some("cron"));

        let snapshot = run_with_workload(None, || async { AsyncContextSnapshot::capture() }).await;
        let hidden = run_with_workload(Some("other".to_string()), || {
            snapshot.scope(async { get_workload() })
        })
        .await;
        assert_eq!(hidden, None);
    }
}
