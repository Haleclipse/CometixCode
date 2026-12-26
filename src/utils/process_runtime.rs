//! Process-lifetime async runtime handle for detached (`void`-style) work.
//!
//! Rust-only carrier — there is no CC file to map to. Classification per
//! PORTING.md § "Node-async → tokio" (necessity tiers): this module is
//! **derived (A3) from the A2 choice**, not a forced transformation. Node has
//! exactly ONE event loop per process, so CC's `void somePromise()`
//! (`AgentTool.tsx:999` `void runWithAgentContext(...)`, `resumeAgent.ts:230`
//! and friends) is detached work whose lifetime is the PROCESS, not the
//! generator that started it. A2 is the root decision that makes that implicit
//! loop need a name: `crate::query::spawn_query` gives every query actor a
//! PRIVATE `current_thread` runtime on its own OS thread and tears it down the
//! instant the actor future resolves, so inside tool execution
//! `tokio::runtime::Handle::try_current()` resolves to the *parent turn's*
//! runtime, and anything spawned onto it is destroyed when that turn ends —
//! the opposite of CC's `void` semantics. Had A2 taken its rejected
//! alternative (spawn actors onto the process runtime itself, requiring the
//! actor future to be `Send`), the ambient runtime would BE the process
//! runtime everywhere and this file would not need to exist — it names Node's
//! implicit "only loop" explicitly, it is not a new mechanism.
//!
//! Per A3, **every entrypoint publishes**: interactive `main.rs` right after
//! building the render-loop runtime, headless `cli/print.rs` right after
//! building its session runtime (the print path branches at `cli/dispatch.rs`
//! before `main.rs::run()` ever executes, so it must publish its own), and
//! the Claude in Chrome fast paths in `entrypoints/cli.rs`
//! (`--claude-in-chrome-mcp`, `--chrome-native-host`) theirs. Detached
//! work that must outlive the spawning turn asks for
//! [`runtime_handle_for_detached_work`].
//!
//! [`AsyncContextSnapshot`] lives here too: it is the A5 transport for the
//! `AsyncLocalStorage` stores across the same thread/runtime/task boundaries
//! this module's A2/A3/A4 choices create.

use std::path::PathBuf;
use std::sync::OnceLock;
use tokio::runtime::{Handle, RuntimeFlavor};

static PROCESS_RUNTIME: OnceLock<Handle> = OnceLock::new();

/// Publish the process-lifetime runtime. Called once per entrypoint
/// (`main.rs`, `cli/print.rs`) right after the runtime is built; later calls
/// are ignored so a test harness or a second entrypoint cannot repoint live
/// detached work at a dying runtime.
pub fn set_process_runtime_handle(handle: Handle) {
    let _ = PROCESS_RUNTIME.set(handle);
}

/// The published process runtime, if an entrypoint has published one.
pub fn process_runtime_handle() -> Option<Handle> {
    PROCESS_RUNTIME.get().cloned()
}

/// Handle to spawn detached work that must outlive the current turn. (The
/// WORK is detached, not the handle.)
///
/// Prefers the published process runtime (CC's single event loop). Falls back
/// to the ambient runtime for entrypoints that never publish — unit tests and
/// embedded/SDK callers — but only when that ambient runtime is
/// multi-threaded: every per-query runtime this port builds is
/// `current_thread` (`query.rs#spawn_query`), so an UNPUBLISHED
/// `current_thread` ambient is almost certainly a turn-scoped runtime, and
/// handing it out re-creates #150 (detached work silently destroyed with the
/// turn). Refusing (`None`) makes those callers fail loudly instead. The
/// published handle is checked first and is exempt from the flavor guard:
/// print's session runtime is `current_thread` yet process-lifetime
/// (block_on-driven for the whole session), and it arrives here via the
/// `OnceLock`, not the fallback.
pub fn runtime_handle_for_detached_work() -> Option<Handle> {
    process_runtime_handle().or_else(|| {
        Handle::try_current()
            .ok()
            .filter(|handle| handle.runtime_flavor() != RuntimeFlavor::CurrentThread)
    })
}

/// Starts `work` and runs it to its end whether or not anyone still waits for
/// it, as a JS promise does: on [`runtime_handle_for_detached_work`], in the
/// caller's stores ([`AsyncContextSnapshot`]). The returned future only
/// waits, so dropping it — an iocraft handler's future goes with its
/// component — drops no work. Without such a runtime (tests, embedders) the
/// returned future is the work. `Err` is the work's panic.
pub fn run_to_end<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> impl std::future::Future<Output = Result<T, tokio::task::JoinError>> + Send + 'static {
    let started = match runtime_handle_for_detached_work() {
        Some(runtime) => Ok(runtime.spawn(AsyncContextSnapshot::capture().scope(work))),
        None => Err(work),
    };
    async move {
        match started {
            Ok(task) => task.await,
            Err(work) => Ok(work.await),
        }
    }
}

/// The `AsyncLocalStorage` stores of the current async context, captured on
/// the spawning side of a boundary and re-entered on the far side.
///
/// Rust-only transport with no CC counterpart. Classification per PORTING.md
/// § "Node-async → tokio": **forced (A5)**. Node's `AsyncLocalStorage`
/// follows every async continuation of the `run` that entered it — awaits,
/// timers, and `void`-detached promises alike (AgentTool.tsx:994-998: "ALS
/// context is captured at invocation time — when this `void` fires — and
/// survives every await inside. No capture/restore needed"). A
/// `tokio::task_local!` is thread-local backed: it is visible only while the
/// future that entered it is polled, or a `sync_scope` closure runs, on the
/// current thread. `std::thread::spawn`, a fresh runtime, `spawn_blocking`
/// and `Handle::spawn` all start with no store, so each such boundary that a
/// CC store crosses must capture here and re-enter there. A2 (per-query
/// thread + runtime) and A4 (`block_on_from_sync`'s scratch thread) add
/// boundaries; A3 detach adds `Handle::spawn` ones.
///
/// One snapshot carries every store, so a boundary is written once and a new
/// store is registered once (here) instead of at every boundary — the
/// per-store hand carries had already left `AGENT_CONTEXT` un-re-entered
/// across `spawn_query` and the tool workers:
/// - `TEAMMATE_CONTEXT` — CC `utils/teammateContext.ts` `teammateContextStorage`
/// - `AGENT_CONTEXT` — CC `utils/agentContext.ts` `agentContextStorage`
///   (the shared object, see its doc)
/// - `CWD_OVERRIDE` — CC `utils/cwd.ts` `cwdOverrideStorage`
/// - `WORKLOAD_STORAGE` — CC `utils/workloadContext.ts` `workloadStorage`
///   (a scope holding `None` is captured and re-entered as one: a boundary)
///
/// The rule is that a capture goes wherever CC's store propagates, whether or
/// not anything on the far side reads it today. The boundaries that do so:
/// the query actor (`query.rs#spawn_query`, `run_query_once_blocking`), the
/// attachment pass of a submitted input or a Skill call's prompt
/// (`process_user_input#get_input_attachment_messages`), an input's pasted images
/// (`process_user_input#process_pasted_images`), the
/// tool workers (`streaming_tool_executor.rs`, `tool_orchestration.rs`), case
/// 2 of [`block_on_from_sync`] and its borrowed-future twin for async
/// `canUseTool` callbacks (`hooks/use_can_use_tool.rs`), the
/// `spawn_blocking` handoffs on an agent's path (`run_agent.rs`, the
/// `spawn_query` handoff in `query_engine.rs`, the six inside print's ask in
/// `query_engine.rs#run_query` — the processUserInput subtree, the
/// `ToolUseContext`, the system prompt, the skills, a block input's image
/// resizing, an orphaned permission's tool gate
/// (`query_helpers.rs#run_orphaned_tool_use`) — the teammate system
/// prompt in `in_process_runner.rs`), the work a REPL turn
/// (`screens/repl.rs#execute_user_input`, run in the turn's workload) hands
/// off — its local commands' threads and async handlers, the session-title
/// generation, the teammate-active mark, the work a local command UI's panel
/// runs (captured when the UI opens, `ActiveLocalCommandUi.async_context`:
/// `/logout`'s `perform_logout`, `/login`'s flow, which
/// `components/console_oauth_flow.rs` starts on this runtime) — print's
/// `claude_authenticate` flow and the detached responses of
/// `claude_oauth_callback` / `claude_oauth_wait_for_completion`
/// (`cli/print.rs#spawn_detached_session_work`) — the
/// AgentTool background launch / backgrounded continuation / resume
/// `Handle::spawn`s, the in-process
/// teammate start, the background session
/// (`tasks/local_main_session_task.rs#start_background_session`), the prompt
/// suggestion chain (the stop hook's `void executePromptSuggestion`, its
/// first speculation, the pipelined suggestion's generation), the OAuth
/// refresh check and 401 handling shared by concurrent callers
/// (`utils/auth.rs#start_shared`, captured where the first caller starts
/// it), the OAuth callback listener's server and `onReady`
/// (`services/oauth/auth_code_listener.rs#wait_for_authorization`) and the
/// rest of its synchronous close (`services/oauth/mod.rs#detach`), and the
/// `void` / microtask / `setImmediate` work scheduled from inside an agent's
/// chain (InstructionsLoaded and elicitation Notification hooks, the remote
/// plan snapshot from ExitPlanMode and `normalizeToolInput`, the
/// auto-mode dump, the channel permission relay, Read's skill-directory
/// loader, in-process MCP transport deliveries, the queued-permission
/// recheck).
///
/// Not used where CC runs outside any agent chain and reads the global state:
/// UI rendering, event callbacks, file watchers. The CwdChanged hook is a
/// Promise continuation inside the caller's chain in CC (`Shell.ts:385-409`),
/// but only the main thread reaches it — `preventCwdChanges = !isMainThread`
/// (`BashTool.tsx:876-877`). The only store the main thread can hold is a
/// workload (a print ask's, a REPL turn's), and CwdChanged runs through
/// `executeHooksOutsideREPL` (`hooks.ts:3003`, `:4260-4275`), which does not
/// run prompt or agent hooks (`:3152-3170`) while command and HTTP hooks do
/// not read the workload; so not capturing there is equivalent.
///
/// Limitation, and a review rejection item: inside a dedicated runtime
/// entered with [`Self::sync_scope`], a task `tokio::spawn`ed locally reads
/// the thread's base value — the one `sync_scope` set — not the value of a
/// nested `scope` active at the moment of the spawn (tokio swaps a scoped
/// value in only while its own future is polled). A local spawn made under a
/// nested scope (a nested agent's override, say) must therefore be written as
/// `tokio::spawn(AsyncContextSnapshot::capture().scope(future))`.
///
/// A store absent at capture stays absent: [`Self::scope`] and
/// [`Self::sync_scope`] enter only what was present, which on a fresh thread
/// or task is exactly "nothing".
#[derive(Clone, Debug, Default)]
pub struct AsyncContextSnapshot {
    teammate_context: Option<crate::utils::teammate_context::TeammateContext>,
    agent_context: Option<crate::utils::agent_context::SharedAgentContext>,
    cwd_override: Option<PathBuf>,
    workload: Option<Option<String>>,
}

impl AsyncContextSnapshot {
    /// The stores visible on the current thread right now (CC
    /// `AsyncLocalStorage.getStore()` for each).
    pub fn capture() -> Self {
        Self {
            teammate_context: crate::utils::teammate_context::TEAMMATE_CONTEXT
                .try_with(Clone::clone)
                .ok(),
            agent_context: crate::utils::agent_context::AGENT_CONTEXT
                .try_with(Clone::clone)
                .ok(),
            cwd_override: crate::utils::cwd::CWD_OVERRIDE
                .try_with(PathBuf::clone)
                .ok(),
            workload: crate::utils::workload_context::WORKLOAD_STORAGE
                .try_with(Clone::clone)
                .ok(),
        }
    }

    /// Re-enter the captured stores for the duration of `future`
    /// (`AsyncLocalStorage.run(store, fn)` for each). For a future handed to
    /// another task, e.g. `Handle::spawn`.
    ///
    /// Built from `Either` layers rather than `async` blocks: each optional
    /// layer then costs a discriminant, not another copy of `future` (an
    /// `async` block holding `future` and awaiting a scope around it can
    /// store it twice), which matters for an agent's whole lifecycle.
    pub fn scope<F>(self, future: F) -> impl std::future::Future<Output = F::Output>
    where
        F: std::future::Future,
    {
        use futures::future::Either;
        let Self {
            teammate_context,
            agent_context,
            cwd_override,
            workload,
        } = self;
        let future = match workload {
            Some(workload) => Either::Left(
                crate::utils::workload_context::WORKLOAD_STORAGE.scope(workload, future),
            ),
            None => Either::Right(future),
        };
        let future = match cwd_override {
            Some(cwd) => Either::Left(crate::utils::cwd::CWD_OVERRIDE.scope(cwd, future)),
            None => Either::Right(future),
        };
        let future = match agent_context {
            Some(store) => {
                Either::Left(crate::utils::agent_context::AGENT_CONTEXT.scope(store, future))
            }
            None => Either::Right(future),
        };
        match teammate_context {
            Some(context) => Either::Left(
                crate::utils::teammate_context::TEAMMATE_CONTEXT.scope(context, future),
            ),
            None => Either::Right(future),
        }
    }

    /// Re-enter the captured stores around a synchronous body on the current
    /// thread. Wrapping a dedicated `current_thread` runtime's `block_on` in
    /// it reaches every task that runtime polls — the root future and
    /// anything it `tokio::spawn`s locally — which is as close as tokio gets
    /// to ALS reaching every continuation. Those local tasks see these
    /// values, never a nested scope's; see the limitation on
    /// [`AsyncContextSnapshot`].
    pub fn sync_scope<T>(self, body: impl FnOnce() -> T) -> T {
        let Self {
            teammate_context,
            agent_context,
            cwd_override,
            workload,
        } = self;
        let body = move || match workload {
            Some(workload) => {
                crate::utils::workload_context::WORKLOAD_STORAGE.sync_scope(workload, body)
            }
            None => body(),
        };
        let body = move || match cwd_override {
            Some(cwd) => crate::utils::cwd::CWD_OVERRIDE.sync_scope(cwd, body),
            None => body(),
        };
        let body = move || match agent_context {
            Some(store) => crate::utils::agent_context::AGENT_CONTEXT.sync_scope(store, body),
            None => body(),
        };
        match teammate_context {
            Some(context) => {
                crate::utils::teammate_context::TEAMMATE_CONTEXT.sync_scope(context, body)
            }
            None => body(),
        }
    }
}

/// Run an async future to completion from SYNC code that may already be inside
/// a runtime. The one safe shape for this port's sync bridges.
///
/// Classification per PORTING.md § "Node-async → tokio" A4: **derived**
/// from A2 plus the choice to keep some interfaces sync (CC has no
/// sync-waits-on-async at all — JS is async throughout). If either root
/// decision changed — actors on the process runtime, or the sync interfaces
/// going async — these branches would collapse.
///
/// `tokio::task::block_in_place` PANICS on a `current_thread` runtime
/// ("can call blocking only when running on the multi-threaded runtime"), and
/// every query actor is exactly that ([`crate::query::spawn_query`] builds
/// `new_current_thread`). So a bridge written as
/// `block_in_place(|| handle.block_on(fut))` is a live panic for any sync
/// permission/classifier path a subagent reaches — the caller just has to be
/// unlucky enough to need it.
///
/// The three cases, in the order they are checked:
/// 1. Ambient MULTI-thread runtime — `block_in_place` is legal and cheapest:
///    it moves the current worker out of the pool so the runtime keeps
///    progressing while this thread blocks. The future is then polled here
///    by `block_on_with_own_parker`, not `Handle::block_on`: that one
///    parks on tokio's thread-local parker, the same one an outer
///    `Runtime::block_on` on this thread parks on — the interactive render
///    loop under `main.rs`'s `rt.block_on` among them — and takes a wake
///    sent to the outer loop meanwhile as a spurious one of its own; the
///    outer loop then sleeps until something else wakes it (FWR-7).
/// 2. Ambient CURRENT-thread runtime — blocking the only thread would deadlock
///    and `block_in_place` would panic, so the future is handed to a scratch
///    thread with its own runtime and this thread waits on the join. The
///    scratch thread is a new thread, so the caller's `AsyncLocalStorage`
///    stores travel with the future ([`AsyncContextSnapshot`]); in CC the
///    awaited work is a plain continuation and sees them.
/// 3. No runtime at all — plain `Runtime::new().block_on`.
///
/// Cases 1 and 3 poll the future on the calling thread, where the caller's
/// task-locals are already visible.
///
/// `None` means no runtime could be created; callers own the fallback, because
/// the right answer differs (deny for a permission gate, fail-closed for a
/// classifier).
pub fn block_on_from_sync<F>(future: F) -> Option<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Handle::try_current() {
        Ok(handle) => match handle.runtime_flavor() {
            RuntimeFlavor::CurrentThread => {
                // Case 2: a scratch runtime on its own thread. The ambient
                // current_thread runtime keeps its single thread free to be
                // driven by whoever owns it.
                let async_context = AsyncContextSnapshot::capture();
                std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()
                        .map(|runtime| async_context.sync_scope(|| runtime.block_on(future)))
                })
                .join()
                .ok()
                .flatten()
            }
            // Case 1.
            _ => Some(tokio::task::block_in_place(|| {
                block_on_with_own_parker(future)
            })),
        },
        // Case 3.
        Err(_) => tokio::runtime::Runtime::new()
            .ok()
            .map(|runtime| runtime.block_on(future)),
    }
}

/// Polls `future` to completion on the calling thread, which sleeps in
/// `std::thread::park` between polls until this call's own flag is set. The
/// flag, not the thread's park token, says the future was woken: a nested
/// call on the same thread may take the token, never the flag, and tokio's
/// parker (its own mutex and condvar) is not touched at all, so a wake meant
/// for an outer `block_on` on this thread — tokio's, or a futures executor's
/// with its own flag — stays with it. The multi-thread runtime's workers
/// drive its IO and timers, as they do for a future in `Handle::block_on`.
///
/// Unlike `Handle::block_on`, the future is polled outside the runtime's
/// entered state (`block_in_place` left it) and with no coop budget. The
/// handle stays current, so spawning, timers and IO work as before; tokio's
/// guards against blocking inside async code no longer fire, though, so
/// code under this bridge must not call `Handle::block_on`,
/// `Runtime::block_on` or a `blocking_*` method, drop a `Runtime`, or call a
/// tokio mpsc `try_recv` (it parks on a busy channel): each would park on
/// tokio's shared parker again. Boxed as `Handle::block_on` boxes a large
/// future, so a 2 MiB worker's stack does not hold it.
fn block_on_with_own_parker<F: std::future::Future>(future: F) -> F::Output {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Wake, Waker};

    struct ThreadNotify {
        thread: std::thread::Thread,
        woken: AtomicBool,
    }

    impl Wake for ThreadNotify {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.woken.store(true, Ordering::Release);
            self.thread.unpark();
        }
    }

    let notify = Arc::new(ThreadNotify {
        thread: std::thread::current(),
        woken: AtomicBool::new(false),
    });
    let waker = Waker::from(Arc::clone(&notify));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        while !notify.woken.swap(false, Ordering::Acquire) {
            std::thread::park();
        }
    }
}

/// Explicit test-entrypoint fixture for components/services that schedule
/// process-lifetime work, such as notification timers. The runtime itself must
/// outlive each component's render loop; publishing a test-local handle alone
/// would leave PROCESS_RUNTIME pointing at a dropped executor.
///
/// Tests run in separate processes under nextest. Tests of unpublished or
/// print/query runtime topologies deliberately do not call this fixture.
#[cfg(test)]
pub(crate) fn initialize_test_process_runtime() {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test process runtime")
    });
    set_process_runtime_handle(runtime.handle().clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The regression this module exists for: a detached future spawned from
    /// inside a short-lived per-query runtime must survive that runtime being
    /// dropped, exactly as a `void` promise survives a CC generator returning.
    ///
    /// Without [`runtime_handle_for_detached_work`] the spawn lands on the
    /// inner `current_thread` runtime and is destroyed with it — which is
    /// precisely how a background Agent stopped ever reaching a terminal state.
    #[test]
    fn detached_work_outlives_the_spawning_query_runtime() {
        let process_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("process runtime");
        set_process_runtime_handle(process_runtime.handle().clone());

        // A task destroyed with its runtime drops this sender, which fails the
        // wait below at once.
        let (finished_tx, finished_rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        // Stands in for `spawn_query`'s private per-query runtime: built here,
        // dropped as soon as its `block_on` returns.
        {
            let query_runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("per-query runtime");
            query_runtime.block_on(async {
                let handle = runtime_handle_for_detached_work().expect("detached handle");
                handle.spawn(async move {
                    let _ = started_tx.send(());
                    // Only completes after the spawning runtime is gone.
                    let _ = tokio::task::spawn_blocking(move || release_rx.recv()).await;
                    let _ = finished_tx.send(());
                });
            });
            // `query_runtime` drops here — the parent turn is over.
        }

        eprintln!("process runtime: waiting for the detached task's first poll");
        started_rx
            .recv()
            .expect("detached task must be polled at least once");
        let _ = release_tx.send(());

        eprintln!("process runtime: waiting for the detached task to finish");
        finished_rx
            .recv()
            .expect("detached work must keep running after the per-query runtime is dropped");
    }

    /// The headless (#150 print-mode) topology: `cli/print.rs` builds ONE
    /// `current_thread` session runtime, publishes its handle, and drives it
    /// with `block_on` for the whole session, while `query_engine` tool
    /// execution runs inside a NESTED per-query `current_thread` runtime.
    /// Detached work resolved from inside that nested runtime must land on the
    /// published session runtime and survive the nested runtime's drop.
    ///
    /// Isolation note: the `OnceLock` is process-global and
    /// [`detached_work_outlives_the_spawning_query_runtime`] publishes a
    /// multi_thread handle. Under nextest (the gate) every test is its own
    /// process, so the publish below always wins; under plain `cargo test`
    /// another test may have won the race, in which case the print topology
    /// cannot be reproduced and the test logs a note and skips — detected by
    /// flavor, since this is the only test in this crate that publishes a
    /// `current_thread` handle.
    #[test]
    fn published_print_session_runtime_carries_detached_work_from_a_nested_query_runtime() {
        // What print.rs does at startup.
        let session_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("print-style session runtime");
        if process_runtime_handle().is_none() {
            set_process_runtime_handle(session_runtime.handle().clone());
        }
        let published = process_runtime_handle().expect("published handle");
        if published.runtime_flavor() != RuntimeFlavor::CurrentThread {
            eprintln!(
                "note: another test in this process already published a multi_thread \
                 handle; the print topology is not reproducible here. Skipping — the \
                 gate (nextest) runs this test in its own process where the publish \
                 always wins."
            );
            return;
        }

        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        // Stands in for the per-query runtime `spawn_query` builds under
        // `query_engine::ask` — tool execution's ambient runtime in print mode.
        {
            let query_runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("per-query runtime");
            query_runtime.block_on(async {
                let handle = runtime_handle_for_detached_work()
                    .expect("must resolve to the published session handle");
                // If this handle were the ambient per-query runtime (the #150
                // bug), the task would be destroyed with it below and `done_rx`
                // would resolve to RecvError instead of ().
                handle.spawn(async move {
                    let _ = done_tx.send(());
                });
            });
            // Per-query runtime drops here; the detached task must not.
        }

        // Drive the published session runtime the way print.rs does — via
        // block_on. A current_thread runtime only makes progress while driven,
        // so this is also the proof the spawn landed on THIS runtime.
        // A spawn that landed on a runtime nobody drives leaves the test to the
        // harness timeout.
        eprintln!("process runtime: waiting for the published runtime to run the task");
        let outcome = session_runtime.block_on(done_rx);
        assert!(
            outcome.is_ok(),
            "detached work must survive the nested per-query runtime's drop"
        );
    }

    /// The fallback refusal: with NO published handle, asking for a detached
    /// handle from inside a bare `current_thread` runtime must return `None` —
    /// an unpublished `current_thread` ambient is almost certainly a
    /// turn-scoped per-query runtime, and handing it out re-creates #150.
    ///
    /// Isolation note: the refusal is only observable while the process-global
    /// `OnceLock` is empty. Under nextest (the gate) this test runs in its own
    /// process and nothing here publishes, so the refusal branch always runs;
    /// under plain `cargo test` a sibling test may have published first, in
    /// which case the refusal is unreachable and the test logs a note and
    /// falls back to the invariant that holds in EVERY `OnceLock` state: a
    /// returned handle is never an unpublished current_thread ambient.
    #[test]
    fn runtime_handle_for_detached_work_refuses_an_unpublished_current_thread_ambient() {
        let bare_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("bare current_thread runtime");
        bare_runtime.block_on(async {
            let already_published = process_runtime_handle().is_some();
            let handle = runtime_handle_for_detached_work();

            // Always-valid invariant, independent of OnceLock state.
            if let Some(handle) = &handle {
                assert!(
                    already_published || handle.runtime_flavor() != RuntimeFlavor::CurrentThread,
                    "an unpublished current_thread ambient must never be handed out"
                );
            }

            if already_published {
                eprintln!(
                    "note: a sibling test already published the process handle in this \
                     process; the refusal branch is unreachable here. Skipping — the \
                     gate (nextest) runs this test in its own unpublished process."
                );
                return;
            }
            assert!(
                handle.is_none(),
                "with no published process runtime, a current_thread ambient must be \
                 refused, not handed out as a detach target"
            );
        });
    }

    /// CC's three `AsyncLocalStorage` stores reach every continuation of the
    /// `run` that entered them, `void`-detached work included. A snapshot
    /// carries all three — teammate, agent, cwd override — over the boundaries
    /// that drop task-locals: a fresh thread (`sync_scope`), the blocking pool
    /// (`sync_scope`), and a task detached onto the process runtime (`scope`),
    /// the shape the A3 detach points use. A bare thread sees none of them, and
    /// the caller's own reads are untouched afterwards.
    ///
    /// The agent store is CC's one mutable object (`consumeInvokingRequestId`
    /// flips `invocationEmitted` in place, `agentContext.ts:173`): consuming it
    /// across the boundary consumes it for the caller too.
    #[test]
    fn async_context_snapshot_carries_every_store_across_thread_and_task_boundaries() {
        use crate::utils::agent_context::{
            consume_invoking_request_id, get_agent_context, run_with_agent_context,
            subagent_spawn_context,
        };
        use crate::utils::cwd::{get_cwd, run_with_cwd_override};
        use crate::utils::teammate_context::{
            CreateTeammateContextConfig, create_teammate_context, get_teammate_context,
            run_with_teammate_context,
        };
        use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};
        use std::path::PathBuf;

        type Seen = (Option<String>, Option<String>, PathBuf);
        fn observe() -> Seen {
            (
                get_teammate_context().map(|context| context.agent_id),
                get_agent_context().map(|context| context.agent_id().to_string()),
                get_cwd(),
            )
        }

        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        let process_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("process runtime");
        let caller_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("caller runtime");
        let teammate = create_teammate_context(CreateTeammateContextConfig {
            agent_id: "worker@team".to_string(),
            agent_name: "worker".to_string(),
            team_name: "team".to_string(),
            color: None,
            plan_mode_required: false,
            parent_session_id: "parent-session".to_string(),
            abort_controller: crate::tool::AbortController::default(),
        });
        let agent = subagent_spawn_context(
            "agent-snapshot",
            "Explore",
            true,
            Some("req_snapshot".to_string()),
        );
        let carried = || {
            (
                Some("worker@team".to_string()),
                Some("agent-snapshot".to_string()),
                PathBuf::from("/worktrees/agent"),
            )
        };

        let (bare, thread, blocking, detached, consumed_across, consumed_here) = caller_runtime
            .block_on(run_with_teammate_context(
                teammate,
                run_with_agent_context(agent, || {
                    run_with_cwd_override(PathBuf::from("/worktrees/agent"), async {
                        let bare = std::thread::spawn(observe).join().unwrap();
                        let snapshot = AsyncContextSnapshot::capture();
                        let thread = {
                            let snapshot = snapshot.clone();
                            std::thread::spawn(move || snapshot.sync_scope(observe))
                                .join()
                                .unwrap()
                        };
                        let blocking = {
                            let snapshot = snapshot.clone();
                            process_runtime
                                .spawn_blocking(move || snapshot.sync_scope(observe))
                                .await
                                .unwrap()
                        };
                        let detached = process_runtime
                            .spawn(snapshot.scope(async {
                                tokio::task::yield_now().await;
                                (observe(), consume_invoking_request_id())
                            }))
                            .await
                            .unwrap();
                        (
                            bare,
                            thread,
                            blocking,
                            detached.0,
                            detached.1,
                            consume_invoking_request_id(),
                        )
                    })
                }),
            ));

        assert_eq!(bare, (None, None, PathBuf::from("/projects/original")));
        assert_eq!(thread, carried());
        assert_eq!(blocking, carried());
        assert_eq!(detached, carried());
        assert_eq!(
            consumed_across.map(|(request_id, _)| request_id).as_deref(),
            Some("req_snapshot")
        );
        assert_eq!(consumed_here, None, "the agent store is one shared object");
        assert_eq!(observe(), (None, None, PathBuf::from("/projects/original")));
    }

    /// `block_on_from_sync` case 2 runs the future on a scratch thread. In CC
    /// that future is a plain awaited continuation of the caller, so the
    /// caller's stores must reach it — here the innermost of two nested cwd
    /// overrides, as `runWithCwdOverride` nesting returns.
    #[test]
    fn block_on_from_sync_scratch_thread_keeps_the_callers_async_context() {
        use crate::utils::cwd::{get_cwd, run_with_cwd_override};
        use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};
        use std::path::PathBuf;

        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        let actor_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("actor runtime");

        let seen = actor_runtime.block_on(run_with_cwd_override(
            PathBuf::from("/worktrees/outer"),
            run_with_cwd_override(PathBuf::from("/worktrees/inner"), async {
                assert_eq!(
                    Handle::current().runtime_flavor(),
                    RuntimeFlavor::CurrentThread,
                    "case 2 is the current_thread branch"
                );
                block_on_from_sync(async { get_cwd() })
            }),
        ));

        assert_eq!(seen, Some(PathBuf::from("/worktrees/inner")));
        assert_eq!(get_cwd(), PathBuf::from("/projects/original"));
    }

    /// `tokio::task::block_in_place` PANICS on a `current_thread` runtime, and
    /// EVERY query actor is one (`query.rs#spawn_query` builds
    /// `new_current_thread`). The port's sync bridges — the headless-ask tail
    /// and the auto-mode classifier — are reached from inside tool execution,
    /// i.e. from inside that actor, so a hand-rolled
    /// `block_in_place(|| handle.block_on(…))` there is a live crash waiting
    /// for the first caller that needs it.
    ///
    /// This pins all three shapes [`block_on_from_sync`] must survive.
    #[test]
    fn block_on_from_sync_survives_every_runtime_shape() {
        // 1. Inside a current_thread runtime — the query-actor case, the one
        //    that used to panic.
        let actor_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("actor runtime");
        let inside_current_thread =
            actor_runtime.block_on(async { block_on_from_sync(async { 41 + 1 }) });
        assert_eq!(inside_current_thread, Some(42));

        // 2. Inside a multi_thread runtime — block_in_place is legal there.
        let pool_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("pool runtime");
        let inside_multi_thread =
            pool_runtime.block_on(async { block_on_from_sync(async { "ok" }) });
        assert_eq!(inside_multi_thread, Some("ok"));

        // 3. No ambient runtime at all.
        assert_eq!(block_on_from_sync(async { 7u8 }), Some(7));
    }
}

/// FWR-9 regression tests for [`block_on_from_sync`]'s multi-thread arm.
///
/// Maps to: no CC file. Rust-only glue (PORTING.md § 测试规范, purposes 1
/// and 2): JS has no sync wait on async at all, and this bridge is the
/// port's own carrier for one. The old arm, `block_in_place(||
/// handle.block_on(fut))`, parked on tokio's thread-local `CachedParkThread`,
/// the parker an outer `Runtime::block_on` on the same thread parks on — the
/// interactive render loop under `main.rs`'s `rt.block_on`. A wake sent to
/// the outer future while the bridge waited set that parker's single token,
/// the bridge took it as its own, and the outer `block_on` then slept until
/// something else woke it (FWR-7). Fixed in 27270614 by
/// `block_on_with_own_parker`.
#[cfg(test)]
mod phase_1219_a_tests {
    use super::*;
    use std::future::{Future, poll_fn};
    use std::pin::Pin;
    use std::sync::mpsc;
    use std::task::{Poll, Waker};
    use std::time::Duration;

    /// Turns a hang into a failure with a message. A working bridge reports
    /// within one round of wakes; this is never the criterion.
    const HANG_BACKSTOP: Duration = Duration::from_secs(20);

    fn multi_thread_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("multi-thread runtime")
    }

    /// A future for the bridge that another thread completes after waking
    /// `wakers` in order.
    ///
    /// Its first poll registers on a tokio oneshot, lets the waking thread
    /// go, and returns `Pending` only once that thread has woken `wakers` and
    /// sent on the oneshot (whose wake reaches this future's own waker).
    /// Every wake is therefore pending before the bridge first sleeps. That
    /// rules out the one interleaving in which the old bridge passes by
    /// luck: the oneshot's wake landing after the bridge's last sleep would
    /// leave a token on the shared parker for the outer `block_on`.
    fn woken_from_another_thread(wakers: Vec<Waker>) -> impl Future<Output = ()> + Send + 'static {
        let (completion_tx, mut completion_rx) = tokio::sync::oneshot::channel::<()>();
        let (registered_tx, registered_rx) = mpsc::channel::<()>();
        let waking = std::thread::spawn(move || {
            registered_rx
                .recv()
                .expect("the bridged future registers its wait before anyone is woken");
            for waker in wakers {
                waker.wake();
            }
            completion_tx
                .send(())
                .expect("the bridged future is still waiting on the oneshot");
        });
        let mut waking = Some(waking);
        poll_fn(move |cx| match waking.take() {
            Some(waking) => {
                assert!(
                    Pin::new(&mut completion_rx).poll(cx).is_pending(),
                    "nothing completes the wait before the waking thread is let go"
                );
                registered_tx
                    .send(())
                    .expect("the waking thread waits for the registration");
                waking
                    .join()
                    .expect("the waking thread wakes and completes without panicking");
                Poll::Pending
            }
            None => Pin::new(&mut completion_rx)
                .poll(cx)
                .map(|received| received.expect("the waking thread sent on the oneshot")),
        })
    }

    /// `None` once `repolled` reports that the future was polled again,
    /// else the failure to report.
    fn repoll_failure(repolled: &mpsc::Receiver<()>, waiting: &str) -> Option<String> {
        eprintln!("waiting for {waiting} to be polled again after the bridge returned");
        match repolled.recv_timeout(HANG_BACKSTOP) {
            Ok(()) => None,
            Err(mpsc::RecvTimeoutError::Timeout) => Some(format!(
                "{waiting} was never polled again: the wake sent to it while the bridge \
                 waited was lost (FWR-7, fixed by FWR-9 in 27270614)"
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(format!(
                "{waiting} panicked before it was polled again (its panic is printed above)"
            )),
        }
    }

    /// Runs `bridge` inside the first poll of a future under
    /// `Runtime::block_on` on a thread of its own — the render loop's shape —
    /// and fails unless that future is polled again after `bridge` returns.
    /// `bridge` gets the future's waker, and nothing else wakes the future,
    /// so a second poll means that wake reached it.
    fn assert_outer_block_on_polled_again(bridge: impl FnOnce(Waker) + Send + 'static) {
        let (repolled_tx, repolled_rx) = mpsc::channel::<()>();
        let runner = std::thread::spawn(move || {
            let runtime = multi_thread_runtime();
            let mut bridge = Some(bridge);
            runtime.block_on(poll_fn(move |cx| match bridge.take() {
                Some(bridge) => {
                    bridge(cx.waker().clone());
                    Poll::Pending
                }
                None => {
                    let _ = repolled_tx.send(());
                    Poll::Ready(())
                }
            }));
        });
        if let Some(failure) = repoll_failure(&repolled_rx, "the outer block_on's future") {
            // The runner may stay parked for good; it ends with the test
            // process.
            panic!("{failure}");
        }
        runner
            .join()
            .expect("the outer block_on returns once its future is ready");
    }

    /// The render loop's case: another thread wakes the outer `block_on`
    /// while a bridge under it waits on its own future. Under the old bridge
    /// the bridge took that wake and the outer future was never polled
    /// again.
    #[test]
    fn block_on_from_sync_leaves_the_outer_block_on_the_wake_sent_to_it_meanwhile() {
        assert_outer_block_on_polled_again(|outer| {
            assert_eq!(
                block_on_from_sync(woken_from_another_thread(vec![outer])),
                Some(())
            );
        });
    }

    /// A bridge inside a bridge: the waking thread wakes the outer
    /// `block_on`, then the middle bridge's future, then completes the
    /// innermost one. Each waiting level must keep its own wake — the
    /// innermost must take neither the middle's nor the outer's — which a
    /// per-call flag gives and the thread's single park token would not.
    /// Under the old bridge all three wakes set tokio's one parker token, the
    /// innermost took it, and the middle bridge slept for good.
    #[test]
    fn nested_block_on_from_sync_leaves_each_waiting_level_its_own_wake() {
        assert_outer_block_on_polled_again(|outer| {
            let mut outer = Some(outer);
            let middle = poll_fn(move |cx| match outer.take() {
                Some(outer) => {
                    let wakers = vec![outer, cx.waker().clone()];
                    assert_eq!(
                        block_on_from_sync(woken_from_another_thread(wakers)),
                        Some(())
                    );
                    Poll::Pending
                }
                None => Poll::Ready(()),
            });
            assert_eq!(block_on_from_sync(middle), Some(()));
        });
    }

    /// The bridge on a runtime worker, in a spawned task: `block_in_place`
    /// hands the worker's core off and the bridge sleeps on the worker
    /// thread, while another thread wakes the task. The task must be polled
    /// again. Not a before/after case — a task's wake goes to the scheduler,
    /// not to a thread parker, so the old bridge passed too; it pins the
    /// worker shape of the new bridge, which the shape test in `tests`
    /// (`block_on_from_sync_survives_every_runtime_shape`) only reaches from
    /// `Runtime::block_on`'s own thread.
    #[test]
    fn block_on_from_sync_in_a_worker_task_leaves_the_task_its_wake() {
        let runtime = multi_thread_runtime();
        let (repolled_tx, repolled_rx) = mpsc::channel::<()>();
        let mut bridged = false;
        let _task = runtime.spawn(poll_fn(move |cx| {
            if bridged {
                let _ = repolled_tx.send(());
                return Poll::Ready(());
            }
            bridged = true;
            assert_eq!(
                block_on_from_sync(woken_from_another_thread(vec![cx.waker().clone()])),
                Some(())
            );
            Poll::Pending
        }));
        if let Some(failure) = repoll_failure(&repolled_rx, "the spawned task") {
            // Dropping the runtime would wait for a worker stuck in the bridge.
            runtime.shutdown_background();
            panic!("{failure}");
        }
    }
}
