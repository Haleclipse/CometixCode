//! Maps to: CC `Tool.ts` — the Tool interface and its `ToolUseContext`.
//!
//! `ToolUseContext` (CC Tool.ts:158) flows through tool orchestration,
//! execution, hooks, and permission checks. The full CC type carries
//! model/tool options, app-state callbacks, abort controller, notifications,
//! and file caches; this port carries the fields currently exercised by tool
//! execution. `sendOSNotification` (Tool.ts:211) is not carried: its only
//! callers are the computer-use modules, which are not ported.
//!
//! `ToolCall` below is the behavioral half of CC `Tool` (`call`, Tool.ts:379).
//! The model/API-visible metadata half stays in `crate::types::tools::Tool`
//! (consumed by `utils/api.ts#toolToAPISchema` equivalents).

use crate::types::message::Message;
use crate::types::permissions::{
    AdditionalWorkingDirectory, PermissionMode, ToolPermissionRulesBySource,
};
use crate::types::tools::Tool;
use crate::utils::query_helpers::ReadFileStateEntry;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Maps to: CC `Tool.ts:123-148#ToolPermissionContext`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPermissionContext {
    pub mode: PermissionMode,
    /// Maps to CC `Tool.ts:125` `additionalWorkingDirectories`: JS Map keeps
    /// insertion order, also observed by runAgent.ts:504-506 prompt assembly.
    #[serde(default)]
    pub additional_working_directories: indexmap::IndexMap<String, AdditionalWorkingDirectory>,
    #[serde(default)]
    pub always_allow_rules: ToolPermissionRulesBySource,
    #[serde(default)]
    pub always_deny_rules: ToolPermissionRulesBySource,
    #[serde(default)]
    pub always_ask_rules: ToolPermissionRulesBySource,
    /// Maps to CC `ToolPermissionContext.isBypassPermissionsModeAvailable`.
    #[serde(default)]
    pub is_bypass_permissions_mode_available: bool,
    /// Maps to CC `ToolPermissionContext.isAutoModeAvailable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_auto_mode_available: Option<bool>,
    /// Maps to CC `ToolPermissionContext.strippedDangerousRules`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stripped_dangerous_rules: Option<ToolPermissionRulesBySource>,
    /// Maps to CC `ToolPermissionContext.shouldAvoidPermissionPrompts`.
    #[serde(default)]
    pub should_avoid_permission_prompts: bool,
    /// Maps to CC `ToolPermissionContext.awaitAutomatedChecksBeforeDialog`.
    #[serde(default)]
    pub await_automated_checks_before_dialog: bool,
    /// Maps to CC `ToolPermissionContext.prePlanMode`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_plan_mode: Option<PermissionMode>,
}

/// Rust trait projection of CC `Tool.ts:150-159#getEmptyToolPermissionContext`.
impl Default for ToolPermissionContext {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Default,
            additional_working_directories: indexmap::IndexMap::new(),
            always_allow_rules: HashMap::new(),
            always_deny_rules: HashMap::new(),
            always_ask_rules: HashMap::new(),
            is_bypass_permissions_mode_available: false,
            is_auto_mode_available: None,
            stripped_dangerous_rules: None,
            should_avoid_permission_prompts: false,
            await_automated_checks_before_dialog: false,
            pre_plan_mode: None,
        }
    }
}

/// Owned Rust carrier for CC `ToolUseContext.getAppState` overrides.
///
/// The normal REPL path reads [`crate::state::store::AppStore`]. Forked command
/// contexts can install a projection callback, matching
/// `createGetAppStateWithAllowedTools(baseGetAppState, allowedTools)` without
/// mutating the root store.
#[derive(Clone, Default)]
pub struct GetAppStateCallback(
    pub  Option<
        std::sync::Arc<
            dyn Fn() -> std::sync::Arc<crate::state::app_state_store::AppState> + Send + Sync,
        >,
    >,
);

impl GetAppStateCallback {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn() -> std::sync::Arc<crate::state::app_state_store::AppState> + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    fn get(&self) -> Option<std::sync::Arc<crate::state::app_state_store::AppState>> {
        self.0.as_ref().map(|callback| callback())
    }
}

impl std::fmt::Debug for GetAppStateCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "GetAppStateCallback(set)"
        } else {
            "GetAppStateCallback(unset)"
        })
    }
}

impl PartialEq for GetAppStateCallback {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Live `AppStore` handle for CC `getAppState` / `setAppState`.
///
/// CC's `ToolUseContext` always has both (`Tool.ts:182-183`), so the store is
/// not optional here either. A context nobody attached to a session's store
/// (a test's, a one-off evaluation's) owns a private one — see
/// [`AppStoreRef::default`].
///
/// Also carries subagent write-isolation flags so
/// [`QueryParams::tool_use_context`] can rebuild loop-local contexts without
/// losing `createSubagentContext` semantics.
/// Excluded from `PartialEq` (handle identity is not part of tool-context equality).
///
/// The store itself is private, so stepping around the [`Self::writable`]
/// fence has to be spelled out: it is reached through CC's handles —
/// [`Self::get_app_state`], [`Self::set_app_state`] and
/// [`Self::set_app_state_decided`], [`Self::store_for_set_app_state`] where
/// the `setAppState` is handed on as a value — or, fence-free, through
/// [`Self::store_for_tasks`].
#[derive(Clone)]
pub struct AppStoreRef {
    store: crate::state::store::AppStore,
    /// Maps to: CC `shareSetAppState` (default true).
    pub writable: bool,
    /// Maps to: CC async getAppState `shouldAvoidPermissionPrompts` overlay.
    pub avoid_permission_prompts_overlay: bool,
    /// Maps to CC `SubagentContextOverrides.getAppState`.
    pub get_state_override: GetAppStateCallback,
}

impl Default for AppStoreRef {
    /// Handles onto a store of their own, holding the default state.
    fn default() -> Self {
        Self {
            store: crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            ),
            writable: true,
            avoid_permission_prompts_overlay: false,
            get_state_override: GetAppStateCallback::default(),
        }
    }
}

impl AppStoreRef {
    /// Handles for a root (main-thread) context: writable, no permission
    /// overlay, no `getAppState` override. [`Self::store_for_tasks`] relies on
    /// every context's store being the root store, so a derived context must
    /// come from `create_subagent_context`, which keeps the parent's fence.
    pub fn new(store: crate::state::store::AppStore) -> Self {
        Self {
            store,
            writable: true,
            avoid_permission_prompts_overlay: false,
            get_state_override: GetAppStateCallback::default(),
        }
    }

    /// The store CC's `toolUseContext.setAppStateForTasks ??
    /// toolUseContext.setAppState` writes (`BashTool.tsx:886`,
    /// `PowerShellTool.tsx:622`, `AgentTool.tsx:409-412`, `runAgent.ts:338`,
    /// `resumeAgent.ts:57-60`, `SendMessageTool.ts:813`, `attachments.ts:1093`,
    /// `autoDream.ts:200-202`, `forkedAgent.ts:416-417`). A subagent keeps its
    /// parent's store and is fenced only by [`Self::writable`], so CC's
    /// root-reaching handle is this same store with the fence left off: a
    /// subagent whose `setAppState` is a no-op still registers its tasks in
    /// the root store.
    ///
    /// Two reads of the root store's own value come through here as well:
    /// the REPL's `refreshTools` (`REPL.tsx:3211` `computeTools`, which reads
    /// `store.getState()`, not the context's possibly wrapped `getAppState`),
    /// and the permission updates' live-context read, which keeps the store's
    /// own value instead of CC's `getAppState()` view (see
    /// `permission_context::apply_permission_updates_to_live_context`).
    pub fn store_for_tasks(&self) -> &crate::state::store::AppStore {
        &self.store
    }

    /// The store CC's `setAppState` writes when the context hands it on as a
    /// value to code that takes it as a parameter:
    /// `spawnInProcessTeammate(config, context)` (`spawnMultiAgent.ts:899`),
    /// `registerOutOfProcessTeammateTask(setAppState, …)` (`:475`, `:689`),
    /// the runner's `const { setAppState } = toolUseContext`
    /// (`inProcessRunner.ts:902`). Behind a closed [`Self::writable`] fence
    /// that `setAppState` is CC's no-op (`createSubagentContext` without
    /// `shareSetAppState`), so the writes go to a store of their own that
    /// nothing reads: a task registered there never reaches AppState, and an
    /// update to a task that is not in it changes nothing, as with the no-op.
    ///
    /// Read back from it only the task entries written through it. That
    /// store holds the default state, not the root CC's `getAppState()`
    /// reads; every other read goes through [`Self::get_app_state`].
    pub fn store_for_set_app_state(&self) -> crate::state::store::AppStore {
        if self.writable {
            self.store.clone()
        } else {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        }
    }

    /// Maps to: CC `ToolUseContext.getAppState()` — the handle-only body of
    /// [`ToolUseContext::get_app_state`]. A `getAppState` wrapper holds "the
    /// previous getAppState" (`SkillTool.ts:781` `const previousGetAppState =
    /// modifiedContext.getAppState`); a clone of these handles is that value,
    /// without the context around it.
    ///
    /// When `avoid_permission_prompts_overlay` is set, returns a cloned view
    /// with `shouldAvoidPermissionPrompts` forced on (no store write).
    pub fn get_app_state(&self) -> std::sync::Arc<crate::state::app_state_store::AppState> {
        let snap = self
            .get_state_override
            .get()
            .unwrap_or_else(|| self.store.get());
        if self.avoid_permission_prompts_overlay
            && !snap.tool_permission_context.should_avoid_permission_prompts
        {
            let mut state = (*snap).clone();
            let mut permission = (*state.tool_permission_context).clone();
            permission.should_avoid_permission_prompts = true;
            state.tool_permission_context = std::sync::Arc::new(permission);
            return std::sync::Arc::new(state);
        }
        snap
    }

    /// Maps to: CC `ToolUseContext.setAppState(f)` — the handle-only body of
    /// [`ToolUseContext::set_app_state`], for the seams that hold the store
    /// handles without the surrounding context (the headless permission tail
    /// takes owned values so its future stays `'static`). The `writable` gate
    /// is CC `shareSetAppState`, so both entries share ONE definition of it.
    pub fn set_app_state(&self, f: impl FnOnce(&mut crate::state::app_state_store::AppState)) {
        if !self.writable {
            return;
        }
        self.store.replace_with(f);
    }

    /// The handle-only body of [`ToolUseContext::set_app_state_decided`]: a
    /// `setAppState` whose CC updater has a `return prev` branch, so the
    /// closure observes the current root and returns `Same`/`Replace`. Same
    /// `writable` gate as [`Self::set_app_state`].
    pub fn set_app_state_decided(
        &self,
        updater: impl FnOnce(
            &crate::state::store::AppStateRoot,
        ) -> crate::state::store::UpdateDecision<()>,
    ) {
        if !self.writable {
            return;
        }
        self.store.set_state(updater);
    }
}

impl PartialEq for AppStoreRef {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for AppStoreRef {}

impl std::fmt::Debug for AppStoreRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppStoreRef")
    }
}

/// Maps to CC `Tool.ts` `QueryChainTracking`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryChainTracking {
    pub chain_id: String,
    pub depth: u32,
}

/// Cooperative cancellation handle for tool execution.
/// Maps to: CC `Tool.ts` `ToolUseContext.abortController` (:180) —
/// `AbortController`/`AbortSignal` semantics on atomic flags: most tools poll
/// `is_aborted()` (CC `signal.aborted`), and code that must act at the moment
/// of the abort registers [`AbortController::add_abort_listener`] (CC's
/// `'abort'` listeners). Child controllers mirror CC
/// `createChildAbortController(...)`: aborting a parent is visible to
/// children and runs their listeners, while aborting a child is local.
///
/// Also bridges to SDK `AbortSignal` for `side_query` / classifier
/// (`classifyYoloAction(..., signal)`). One SDK pair is cached per controller
/// (CC: one `abortController.signal` per turn, not per tool call).
#[derive(Clone, Debug)]
pub struct AbortController {
    aborted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// DOM AbortSignal `reason`; the first abort wins. Bash/ShellCommand uses
    /// the official `"interrupt"` distinction to avoid killing block-style
    /// foreground commands when a new queued message arrives.
    reason: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    parents: std::sync::Arc<Vec<AbortController>>,
    /// Cached own SDK signal — [`AbortController::signal`] reuses it for the
    /// turn — with the listener that aborts it, registered on this controller
    /// and every ancestor and removed with the last clone of this controller.
    own_sdk: std::sync::Arc<std::sync::Mutex<Option<(anthropic_sdk::AbortSignal, AbortListener)>>>,
    /// Abort listeners that this controller's abort runs: its own and its
    /// descendants' (see [`AbortController::add_abort_listener`]).
    listeners: AbortListenerRegistry,
}

type AbortListenerSlots = std::sync::Mutex<Vec<(u64, std::sync::Arc<AbortListenerEntry>)>>;
type AbortListenerRegistry = std::sync::Arc<AbortListenerSlots>;

struct AbortListenerEntry {
    fired: std::sync::atomic::AtomicBool,
    callback: Box<dyn Fn(&str) + Send + Sync>,
}

impl AbortListenerEntry {
    fn fire(&self, reason: &str) {
        if !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            (self.callback)(reason);
        }
    }
}

impl std::fmt::Debug for AbortListenerEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbortListenerEntry")
            .field("fired", &self.fired)
            .finish_non_exhaustive()
    }
}

/// A registration from [`AbortController::add_abort_listener`]; dropping it
/// removes the listener, like CC's `signal.removeEventListener('abort', …)`.
#[derive(Debug)]
pub struct AbortListener {
    id: u64,
    registries: Vec<std::sync::Weak<AbortListenerSlots>>,
}

impl Drop for AbortListener {
    fn drop(&mut self) {
        for registry in &self.registries {
            let Some(registry) = registry.upgrade() else {
                continue;
            };
            // Released after the lock: dropping a listener may drop what it
            // captured, and that may unregister another listener here.
            let removed: Vec<_> = {
                let mut slots = registry
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let (removed, kept) = std::mem::take(&mut *slots)
                    .into_iter()
                    .partition(|(id, _)| *id == self.id);
                *slots = kept;
                removed
            };
            drop(removed);
        }
    }
}

impl Default for AbortController {
    fn default() -> Self {
        Self {
            aborted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reason: std::sync::Arc::new(std::sync::Mutex::new(None)),
            parents: std::sync::Arc::new(Vec::new()),
            own_sdk: std::sync::Arc::new(std::sync::Mutex::new(None)),
            listeners: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }
}

impl AbortController {
    /// Maps to: DOM `AbortSignal.timeout(ms)` — a signal that aborts, with a
    /// `TimeoutError`, once `duration` has passed. The timer is a wall clock
    /// of its own, as the DOM's is, so it fires whatever the caller's runtime
    /// is doing; it holds the signal until then.
    ///
    /// A thread, not a timer on the process runtime (PORTING A3):
    /// `runtime_handle_for_detached_work` refuses where no process runtime
    /// is published, and a budget that never fires is the hang this signal
    /// is for. The thread sleeps out the whole duration, as the DOM's timer
    /// outlives a finished run; a very long budget leaves it sleeping.
    pub fn timeout(duration: std::time::Duration) -> Self {
        let controller = Self::default();
        let timer = controller.clone();
        let spawned = std::thread::Builder::new()
            .name("cometix-abort-signal-timeout".into())
            .spawn(move || {
                std::thread::sleep(duration);
                timer.abort_with_reason("TimeoutError");
            });
        // No thread, no timer: the signal aborts now rather than never, so a
        // run under it does nothing (a SessionEnd run skips its hooks).
        if spawned.is_err() {
            controller.abort_with_reason("TimeoutError");
        }
        controller
    }

    pub fn child_of(parent: AbortController) -> Self {
        Self {
            aborted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reason: std::sync::Arc::new(std::sync::Mutex::new(None)),
            parents: std::sync::Arc::new(vec![parent]),
            own_sdk: std::sync::Arc::new(std::sync::Mutex::new(None)),
            listeners: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Maps to: CC `signal.addEventListener('abort', listener, { once: true })`
    /// on a signal whose ancestors propagate their abort into it the moment
    /// they abort (`createChildAbortController`, `utils/abortController.ts`).
    /// The listener runs once, inside the `abort()` of this controller or of
    /// whichever ancestor aborts first, and gets that abort's reason (CC's
    /// propagated `signal.reason`).
    ///
    /// Like the DOM, a signal that has already aborted does not run a
    /// listener added afterwards; an abort that races the registration does.
    /// Unlike the DOM, a listener removed while an abort is running its
    /// listeners still runs: the abort took them all before calling any.
    pub fn add_abort_listener(
        &self,
        listener: impl Fn(&str) + Send + Sync + 'static,
    ) -> AbortListener {
        static NEXT_LISTENER_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_LISTENER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut registration = AbortListener {
            id,
            registries: Vec::new(),
        };
        if self.is_aborted() {
            return registration;
        }
        let entry = std::sync::Arc::new(AbortListenerEntry {
            fired: std::sync::atomic::AtomicBool::new(false),
            callback: Box::new(listener),
        });
        self.for_each_in_chain(&mut |controller| {
            let slots = std::sync::Arc::as_ptr(&controller.listeners);
            if registration
                .registries
                .iter()
                .any(|registry| std::ptr::eq(registry.as_ptr(), slots))
            {
                return;
            }
            controller
                .listeners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((id, std::sync::Arc::clone(&entry)));
            registration
                .registries
                .push(std::sync::Arc::downgrade(&controller.listeners));
        });
        // JavaScript cannot abort between the two steps above; another
        // thread can, and that abort must still reach this listener.
        if self.is_aborted() {
            entry.fire(self.reason().as_deref().unwrap_or("abort"));
        }
        registration
    }

    fn for_each_in_chain(&self, visit: &mut dyn FnMut(&AbortController)) {
        visit(self);
        for parent in self.parents.iter() {
            parent.for_each_in_chain(visit);
        }
    }

    pub fn abort(&self) {
        self.abort_with_reason("abort");
    }

    /// Maps to DOM `AbortController.abort(reason)` used by CC with
    /// `reason === 'interrupt'` for submit-while-running.
    pub fn abort_with_reason(&self, reason: impl Into<String>) {
        if let Ok(mut slot) = self.reason.lock() {
            if slot.is_none() {
                *slot = Some(reason.into());
            }
        }
        self.aborted
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // The `abort` event: this controller's listeners and its
        // descendants' — the SDK signals [`Self::signal`] handed out among
        // them — run outside the lock since a listener may register or drop
        // others. Each runs once (`{ once: true }`).
        let listeners = std::mem::take(
            &mut *self
                .listeners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let reason = self.reason().unwrap_or_else(|| "abort".to_string());
        for (_, listener) in listeners {
            listener.fire(&reason);
        }
    }

    /// Return this signal's reason, or the first aborted parent reason.
    pub fn reason(&self) -> Option<String> {
        if self.aborted.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(reason) = self.reason.lock() {
                if reason.is_some() {
                    return reason.clone();
                }
            }
        }
        self.parents.iter().find_map(AbortController::reason)
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted.load(std::sync::atomic::Ordering::SeqCst)
            || self.parents.iter().any(AbortController::is_aborted)
    }

    /// Handle identity check for process-global cancellation owners.
    pub fn same_identity(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.aborted, &other.aborted)
    }

    /// Maps to: CC `AbortController.signal` — the accessor every call site uses
    /// (`AgentTool.tsx:680`, `WebSearchTool.ts:277`, `utils.ts:419`, …).
    /// **One signal per controller.**
    ///
    /// It aborts when this controller or any ancestor does: CC's
    /// `createChildAbortController` (`utils/abortController.ts:68-99`) passes
    /// a parent's abort down level by level, so a request made on a
    /// descendant's signal is cancelled from any level above it. The signal
    /// is aborted from an abort listener, which [`Self::add_abort_listener`]
    /// registers on the whole chain. CC's parent keeps its handler until the
    /// child aborts (`:89-95`) and holds the child weakly; here the listener
    /// is removed with the last clone of this controller instead, so while a
    /// signal is in use its caller must hold a clone of the controller (every
    /// caller does: the controller is a borrowed context's, a local, or moved
    /// into the task that uses the signal).
    ///
    /// Named `sdk_abort_signal` until now, apparently to flag that the return
    /// type comes from `anthropic_sdk`. CC's `.signal` returns a different type
    /// from its owner too (`AbortSignal`, not `AbortController`) and is not
    /// prefixed for it, and this controller has no second signal accessor to
    /// disambiguate against.
    pub fn signal(&self) -> anthropic_sdk::AbortSignal {
        let mut own = self
            .own_sdk
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((signal, _)) = own.as_ref() {
            return signal.clone();
        }

        let (handle, signal) = anthropic_sdk::AbortSignal::pair();
        let listener = {
            let handle = handle.clone();
            self.add_abort_listener(move |_| handle.abort())
        };
        // An abort that lands during the registration runs the listener; one
        // before it does not (a listener added to an aborted signal never
        // runs), so the state is read again now that the listener is in.
        if self.is_aborted() {
            handle.abort();
        }
        *own = Some((signal.clone(), listener));
        signal
    }
}

impl PartialEq for AbortController {
    // Contexts compare by the current *observable* abort state — including
    // propagation from `child_of` parents — not by handle identity. Do not
    // use `==` to test whether two handles share the same controller.
    fn eq(&self, other: &Self) -> bool {
        self.is_aborted() == other.is_aborted()
    }
}

/// Cross-thread tool-progress forwarder carried by the context.
/// Rust seam: CC passes `onProgress` per `tool.call(...)` (Tool.ts:383); this
/// port also carries a context-level sink so orchestration threads reach the
/// query-actor event channel without widening every signature.
#[derive(Clone, Default)]
pub struct ToolProgressSink(
    pub Option<std::sync::Arc<dyn Fn(crate::types::tools::ToolProgress) + Send + Sync>>,
);

/// Maps to: CC `Tool.ts:204` `ToolUseContext.addNotification?`.
/// Owned optional callback carrier; presence is independent of AppStore.
#[derive(Clone, Default)]
pub struct AddNotification(
    pub Option<std::sync::Arc<dyn Fn(crate::context::notifications::Notification) + Send + Sync>>,
);

impl std::fmt::Debug for AddNotification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "AddNotification(set)"
        } else {
            "AddNotification(unset)"
        })
    }
}

impl PartialEq for AddNotification {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(left), Some(right)) => std::sync::Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Maps to: CC `Tool.ts:227`
/// `setInProgressToolUseIDs: (f: (prev: Set<string>) => Set<string>) => void`.
///
/// The set itself is REPL state (`REPL.tsx:1897`); `ToolUseContext` carries only
/// the setter, and tool execution calls it on start and finish. Cometix runs
/// tool execution on the query actor, off the render thread, so the installed
/// closure forwards the update over the actor event channel instead of calling
/// `setState` in-process — same role as [`ToolProgressSink`].
///
/// `None` is CC's `setInProgressToolUseIDs: () => {}` no-op, which the official
/// non-REPL contexts install verbatim: `utils/forkedAgent.ts:425`,
/// `utils/queryContext.ts:166`, `utils/hooks/execAgentHook.ts:136`,
/// `QueryEngine.ts:374,522`.
#[derive(Clone, Default)]
pub struct SetInProgressToolUseIds(pub Option<std::sync::Arc<dyn Fn(&str, bool) + Send + Sync>>);

impl std::fmt::Debug for SetInProgressToolUseIds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "SetInProgressToolUseIds(set)"
        } else {
            "SetInProgressToolUseIds(unset)"
        })
    }
}

impl PartialEq for SetInProgressToolUseIds {
    // Contexts compare on setter presence; the closure itself is identity-free.
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to: CC `Tool.ts:224-226` `setHasInterruptibleToolInProgress`.
///
/// `handlePromptSubmit` uses this ref to decide whether an active turn may be
/// interrupted by a new prompt.  The setter is deliberately separate from the
/// in-progress id setter: a tool can be in progress while its
/// `interruptBehavior()` is `block`.
#[derive(Clone, Default)]
pub struct SetHasInterruptibleToolInProgress(
    pub Option<std::sync::Arc<dyn Fn(bool) + Send + Sync>>,
);

impl std::fmt::Debug for SetHasInterruptibleToolInProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "SetHasInterruptibleToolInProgress(set)"
        } else {
            "SetHasInterruptibleToolInProgress(unset)"
        })
    }
}

impl PartialEq for SetHasInterruptibleToolInProgress {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to: CC `ToolUseContext.handleElicitation` (`QueryEngine.ts:153`) —
/// the print/SDK leg that forwards an MCP elicitation to the SDK consumer as
/// an `elicitation` control request (wired from `cli/print.ts:2189`). Empty
/// in REPL mode, where the ElicitationDialog queue serves instead. CC's
/// signature is `(serverName, params, signal)` (`Tool.ts:198`, `client.ts:2947`):
/// the third argument is the abort signal of whatever is waiting — the tool
/// call's for a -32042 retry, the server request's (`extra.signal`) for
/// print's request handler — and cancels the control request
/// (`structuredIO.ts:469-530`).
#[derive(Clone, Default)]
pub struct HandleElicitationCallback(
    Option<
        std::sync::Arc<
            dyn Fn(
                    String,
                    crate::services::mcp::elicitation_handler::ElicitationRequestParams,
                    AbortController,
                ) -> BoxFuture<
                    'static,
                    crate::services::mcp::elicitation_handler::ElicitationResult,
                > + Send
                + Sync,
        >,
    >,
);

impl HandleElicitationCallback {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(
                String,
                crate::services::mcp::elicitation_handler::ElicitationRequestParams,
                AbortController,
            )
                -> BoxFuture<'static, crate::services::mcp::elicitation_handler::ElicitationResult>
            + Send
            + Sync
            + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    /// The registered handler, when the print/SDK leg is wired.
    #[allow(clippy::type_complexity)]
    pub fn get(
        &self,
    ) -> Option<
        &std::sync::Arc<
            dyn Fn(
                    String,
                    crate::services::mcp::elicitation_handler::ElicitationRequestParams,
                    AbortController,
                ) -> BoxFuture<
                    'static,
                    crate::services::mcp::elicitation_handler::ElicitationResult,
                > + Send
                + Sync,
        >,
    > {
        self.0.as_ref()
    }
}

impl std::fmt::Debug for HandleElicitationCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "HandleElicitationCallback(set)"
        } else {
            "HandleElicitationCallback(unset)"
        })
    }
}

impl PartialEq for HandleElicitationCallback {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

// Mirrors CC `Tool.ts:12` `import type { CanUseToolFn } from
// './hooks/useCanUseTool.js'` — the owned carrier for that fn type is declared
// in `hooks/use_can_use_tool.rs` (the file mapped to the CC file that declares
// it); `tool.rs` only imports it for `ToolUseContext.can_use_tool` (#156
// placement fix, same rule as task #162).
pub use crate::hooks::use_can_use_tool::CanUseToolCallback;

/// The element a tool mounts through [`SetLocalUi`] — CC's `jsx` for the two
/// nodes tools hand `setToolJSX`: BashTool, PowerShellTool and AgentTool's
/// `<BackgroundHint />` (`BashTool.tsx:1451-1456`, `PowerShellTool.tsx:
/// 1234-1239`, `AgentTool.tsx:1173-1178`) and spawnMultiAgent's
/// `<It2SetupPrompt onDone tmuxAvailable />` (`spawnMultiAgent.ts:350-356`),
/// whose `onDone` is the request's responder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalUiElement {
    BackgroundHint,
    It2SetupPrompt(crate::utils::swarm::it2_setup_prompt::It2SetupPromptRequest),
}

/// The `args` of CC `SetToolJSXFn` (`Tool.ts:103-114`) as tools pass them.
/// `isLocalJSXCommand`, `isImmediate` and `clearLocalJSX` are set only by the
/// REPL's own command paths (`processSlashCommand.tsx`, `handlePromptSubmit.ts`,
/// the immediate-command path in `REPL.tsx:4336-4427`), which the port keeps
/// inside the REPL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalUiArgs {
    pub element: LocalUiElement,
    pub should_hide_prompt_input: bool,
    pub should_continue_animation: bool,
    pub show_spinner: bool,
}

/// Maps to: CC `ToolUseContext.setToolJSX?` (`Tool.ts:203`); `None` is
/// `setToolJSX(null)`. Only the REPL provides one (its wrapper,
/// `REPL.tsx:1489-1527`): subagent contexts clear it (`forkedAgent.ts:439`)
/// and the headless engine's context has none (`QueryEngine.ts:335-400`).
#[derive(Clone, Default)]
pub struct SetLocalUi(pub Option<std::sync::Arc<dyn Fn(Option<LocalUiArgs>) + Send + Sync>>);

impl SetLocalUi {
    pub fn new<F>(set: F) -> Self
    where
        F: Fn(Option<LocalUiArgs>) + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(set)))
    }

    /// `if (setToolJSX) setToolJSX(args)`.
    pub fn call(&self, args: Option<LocalUiArgs>) {
        if let Some(set) = &self.0 {
            set(args);
        }
    }

    pub fn is_set(&self) -> bool {
        self.0.is_some()
    }
}

/// The `finally { if (setToolJSX) setToolJSX(null) }` around a tool's run
/// (`BashTool.tsx:979-981`, `PowerShellTool.tsx:851-853`,
/// `AgentTool.tsx:1536-1540`): calls `setToolJSX(null)` however the scope
/// ends — returned, failed, panicked, or its future dropped.
pub struct ClearLocalUiOnExit(pub SetLocalUi);

impl Drop for ClearLocalUiOnExit {
    fn drop(&mut self) {
        self.0.call(None);
    }
}

impl std::fmt::Debug for ToolProgressSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "ToolProgressSink(set)"
        } else {
            "ToolProgressSink(unset)"
        })
    }
}

impl PartialEq for ToolProgressSink {
    // Contexts compare on sink presence; the closure itself is identity-free.
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

impl std::fmt::Debug for SetLocalUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "SetLocalUi(set)"
        } else {
            "SetLocalUi(unset)"
        })
    }
}

impl PartialEq for SetLocalUi {
    // Contexts compare on sink presence; the closure itself is identity-free.
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.setResponseLength: (f: (prev: number) => number)
/// => void` (`Tool.ts:230`). Lengths are the UTF-16 counts CC accumulates.
#[derive(Clone, Default)]
pub struct ResponseLengthSink(
    pub Option<std::sync::Arc<dyn Fn(&dyn Fn(usize) -> usize) + Send + Sync>>,
);

impl ResponseLengthSink {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(&dyn Fn(usize) -> usize) + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    pub fn set(&self, updater: impl Fn(usize) -> usize) {
        if let Some(callback) = &self.0 {
            callback(&updater);
        }
    }

    /// CC's `setResponseLength(length => length + n)`, the form every stream
    /// consumer uses.
    pub fn add(&self, delta: usize) {
        self.set(|length| length.saturating_add(delta));
    }
}

impl std::fmt::Debug for ResponseLengthSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "ResponseLengthSink(set)"
        } else {
            "ResponseLengthSink(unset)"
        })
    }
}

impl PartialEq for ResponseLengthSink {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.updateFileHistoryState: (updater: (prev:
/// FileHistoryState) => FileHistoryState) => void` (`Tool.ts:238-240`).
///
/// Unset is CC's `() => {}`, what every subagent gets
/// (`forkedAgent.ts:432`; also `queryContext.ts:168`, `mcp.ts:132`, whose
/// hosts are not ported): the updater never runs, so the file-history
/// functions capture nothing and return (`fileHistory.ts:103-108`, `:214-218`).
///
/// A set callback calls the updater at most once per call, as the store's
/// `set_state` does: the file-history commit applies its mutation once.
/// It is bound to the store it was built from, so install it after the
/// context's store is attached.
#[derive(Clone, Default)]
pub struct UpdateFileHistoryState(
    #[allow(clippy::type_complexity)]
    pub  Option<
        std::sync::Arc<
            dyn Fn(
                    &mut dyn FnMut(
                        &std::sync::Arc<crate::utils::file_history::FileHistoryState>,
                    )
                        -> std::sync::Arc<crate::utils::file_history::FileHistoryState>,
                ) + Send
                + Sync,
        >,
    >,
);

impl UpdateFileHistoryState {
    /// The main thread's: CC `REPL.tsx:3217-3227`, `QueryEngine.ts:376-384` —
    /// `setAppState(prev => { const updated = updater(prev.fileHistory); if
    /// (updated === prev.fileHistory) return prev; return {...prev,
    /// fileHistory: updated} })`.
    pub fn from_set_app_state(store: crate::state::store::AppStore) -> Self {
        Self(Some(std::sync::Arc::new(move |updater| {
            store.set_state(|prev| {
                let updated = updater(&prev.file_history);
                if std::sync::Arc::ptr_eq(&updated, &prev.file_history) {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                next.file_history = updated;
                crate::state::store::UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
        })))
    }

    pub fn update(
        &self,
        updater: &mut dyn FnMut(
            &std::sync::Arc<crate::utils::file_history::FileHistoryState>,
        )
            -> std::sync::Arc<crate::utils::file_history::FileHistoryState>,
    ) {
        if let Some(callback) = &self.0 {
            callback(updater);
        }
    }
}

impl std::fmt::Debug for UpdateFileHistoryState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "UpdateFileHistoryState(set)"
        } else {
            "UpdateFileHistoryState(unset)"
        })
    }
}

impl PartialEq for UpdateFileHistoryState {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.setStreamMode`; optional in hook contexts.
#[derive(Clone, Default)]
pub struct StreamModeSink(pub Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>);
impl StreamModeSink {
    pub fn set(&self, mode: &str) {
        if let Some(callback) = &self.0 {
            callback(mode);
        }
    }
}
impl std::fmt::Debug for StreamModeSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StreamModeSink")
    }
}
impl PartialEq for StreamModeSink {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to: CC `Tool.ts:150-156` `CompactProgressEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactProgressEvent {
    HooksStart { hook_type: CompactHookType },
    CompactStart,
    CompactEnd,
}

/// The `hookType` of CC's `hooks_start` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactHookType {
    PreCompact,
    PostCompact,
    SessionStart,
}

/// Maps to: CC `ToolUseContext.onCompactProgress?` (`Tool.ts:235`). Only the
/// REPL provides it (`REPL.tsx:3273-3295`); subagent and teammate contexts
/// leave it unset (`forkedAgent.ts:376-461`, `inProcessRunner.ts:1084-1089`).
#[derive(Clone, Default)]
pub struct CompactProgressCallback(
    pub Option<std::sync::Arc<dyn Fn(CompactProgressEvent) + Send + Sync>>,
);

impl CompactProgressCallback {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(CompactProgressEvent) + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    /// `context.onCompactProgress?.(event)`.
    pub fn call(&self, event: CompactProgressEvent) {
        if let Some(callback) = &self.0 {
            callback(event);
        }
    }
}

impl std::fmt::Debug for CompactProgressCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "CompactProgressCallback(set)"
        } else {
            "CompactProgressCallback(unset)"
        })
    }
}

impl PartialEq for CompactProgressCallback {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.setSDKStatus?: (status: SDKStatus) => void`
/// (`Tool.ts:236`): print's sink writes a `system/status` message
/// (`print.ts:2201-2209`); subagents have none (`forkedAgent.ts:441`).
#[derive(Clone, Default)]
pub struct SetSdkStatus(
    pub  Option<
        std::sync::Arc<
            dyn Fn(Option<crate::entrypoints::sdk::core_schemas::SdkStatus>) + Send + Sync,
        >,
    >,
);

impl SetSdkStatus {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(Option<crate::entrypoints::sdk::core_schemas::SdkStatus>) + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    /// `context.setSDKStatus?.(status)`.
    pub fn call(&self, status: Option<crate::entrypoints::sdk::core_schemas::SdkStatus>) {
        if let Some(callback) = &self.0 {
            callback(status);
        }
    }
}

impl std::fmt::Debug for SetSdkStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "SetSdkStatus(set)"
        } else {
            "SetSdkStatus(unset)"
        })
    }
}

impl PartialEq for SetSdkStatus {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.pushApiMetricsEntry`.
#[derive(Clone, Default)]
pub struct ApiMetricsSink(pub Option<std::sync::Arc<dyn Fn(u64) + Send + Sync>>);

impl ApiMetricsSink {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(u64) + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    pub fn push(&self, ttft_ms: u64) {
        if let Some(callback) = &self.0 {
            callback(ttft_ms);
        }
    }
}

impl std::fmt::Debug for ApiMetricsSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "ApiMetricsSink(set)"
        } else {
            "ApiMetricsSink(unset)"
        })
    }
}

impl PartialEq for ApiMetricsSink {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Maps to CC `ToolUseContext.options.refreshTools`.
#[derive(Clone, Default)]
pub struct RefreshToolsCallback(
    pub Option<std::sync::Arc<dyn Fn() -> Vec<crate::types::tools::Tool> + Send + Sync>>,
);

impl RefreshToolsCallback {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn() -> Vec<crate::types::tools::Tool> + Send + Sync + 'static,
    {
        Self(Some(std::sync::Arc::new(callback)))
    }

    pub fn refresh(&self) -> Option<Vec<crate::types::tools::Tool>> {
        self.0.as_ref().map(|callback| callback())
    }
}

impl std::fmt::Debug for RefreshToolsCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "RefreshToolsCallback(set)"
        } else {
            "RefreshToolsCallback(unset)"
        })
    }
}

impl PartialEq for RefreshToolsCallback {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

/// Flattened Rust projection of CC `ToolUseContext.options` used by
/// `SubagentContextOverrides.options`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolUseContextOptions {
    pub commands: std::sync::Arc<Vec<crate::commands::Command>>,
    pub debug: bool,
    pub verbose: bool,
    pub main_loop_model: Option<String>,
    pub tools: Vec<crate::types::tools::Tool>,
    pub thinking_config: Option<crate::utils::thinking::ThinkingConfig>,
    pub mcp_clients: Vec<crate::services::mcp::types::McpServerConnection>,
    pub mcp_resources:
        std::collections::BTreeMap<String, Vec<crate::services::mcp::types::ServerResource>>,
    pub is_non_interactive_session: bool,
    pub agent_definitions:
        std::sync::Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
    pub max_budget_usd: Option<f64>,
    pub custom_system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub query_source: Option<crate::constants::query_source::QuerySource>,
    pub refresh_tools: RefreshToolsCallback,
}

/// Maps to CC `ToolUseContext.fileReadingLimits` (`Tool.ts:251-254`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileReadingLimitsOverride {
    pub max_tokens: Option<f64>,
    pub max_size_bytes: Option<f64>,
}

/// Maps to CC `ToolUseContext.globLimits`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlobLimits {
    pub max_results: Option<usize>,
}

/// Maps to CC `Tool.isSearchOrReadCommand(...)` return value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOrReadCommand {
    pub is_search: bool,
    pub is_read: bool,
}

/// Maps to CC `ToolUseContext.toolDecisions` entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolDecision {
    pub source: String,
    pub decision: String,
    pub timestamp_ms: i64,
}

/// L1 (`FileReadTool fallible source-position state carrier`): CC one
/// JavaScript event-loop turn ≙ one recovered process-wide Rust mutex turn.
/// This gate owns scheduling only; cache and ordered-Set policy remain in
/// their source-shaped owners.
pub struct FileReadSourceTurn;

static FILE_READ_SOURCE_TURN: std::sync::LazyLock<std::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(()));
std::thread_local! {
    static FILE_READ_SOURCE_TURN_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl FileReadSourceTurn {
    pub(crate) fn run<R>(operation: impl FnOnce() -> R) -> R {
        // Contract A clause 6 acquisition order: holding the FileRead gate
        // may enter the store turn (nested), never the reverse — entering
        // this gate while holding the store turn risks AB-BA deadlock.
        debug_assert!(
            !crate::state::store::store_turn_held_by_current_thread(),
            "FileRead gate entered while holding the AppStore turn — either a clause-6 \
             ordering violation (store turn → FileRead gate) or a FileRead re-entry \
             from inside a store-turn effect (itself the re-entry seam below)"
        );
        if FILE_READ_SOURCE_TURN_ACTIVE.with(std::cell::Cell::get) {
            panic!("synchronous FileRead source-turn re-entry is an explicit partial seam");
        }
        let _turn = FILE_READ_SOURCE_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        struct ResetActive;
        impl Drop for ResetActive {
            fn drop(&mut self) {
                FILE_READ_SOURCE_TURN_ACTIVE.with(|active| active.set(false));
            }
        }
        FILE_READ_SOURCE_TURN_ACTIVE.with(|active| active.set(true));
        let _reset = ResetActive;
        operation()
    }
}

/// L1 (`FileReadTool fallible source-position state carrier`): CC independently
/// shallow-shared `readFileState` ≙ an Arc-shared short critical section.
#[derive(Clone)]
pub struct SharedFileStateCache(
    std::sync::Arc<std::sync::Mutex<crate::utils::file_state_cache::FileStateCache>>,
);

impl Default for SharedFileStateCache {
    fn default() -> Self {
        Self::fresh()
    }
}

impl SharedFileStateCache {
    pub(crate) fn fresh() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            crate::utils::file_state_cache::FileStateCache::default(),
        )))
    }

    pub(crate) fn from_entries(entries: Vec<ReadFileStateEntry>) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            crate::utils::file_state_cache::FileStateCache::from_entries(entries),
        )))
    }

    pub(crate) fn from_snapshot(
        snapshot: crate::utils::file_state_cache::FileStateCacheSnapshot,
    ) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            crate::utils::file_state_cache::FileStateCache::from_snapshot(snapshot),
        )))
    }

    pub(crate) fn cloned_contents(&self) -> Self {
        Self::from_snapshot(self.cache_snapshot())
    }

    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn with_cache_in_source_turn<R>(
        &self,
        operation: impl FnOnce(&mut crate::utils::file_state_cache::FileStateCache) -> R,
    ) -> R {
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        operation(&mut cache)
    }

    pub(crate) fn cache_snapshot(&self) -> crate::utils::file_state_cache::FileStateCacheSnapshot {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.snapshot()))
    }

    pub(crate) fn snapshot(&self) -> Vec<ReadFileStateEntry> {
        FileReadSourceTurn::run(|| {
            self.with_cache_in_source_turn(|cache| cache.entries_lru_to_mru())
        })
    }

    pub(crate) fn get(&self, path: &std::path::Path) -> Option<ReadFileStateEntry> {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.get(path)))
    }

    pub(crate) fn set(&self, path: &std::path::Path, entry: ReadFileStateEntry) {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.set(path, entry)));
    }

    pub(crate) fn set_entry(&self, entry: ReadFileStateEntry) {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.set_entry(entry)));
    }

    pub(crate) fn has(&self, path: &std::path::Path) -> bool {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.has(path)))
    }

    pub(crate) fn delete(&self, path: &std::path::Path) -> bool {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.delete(path)))
    }

    pub(crate) fn clear(&self) {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.clear()));
    }

    #[cfg(test)]
    pub(crate) fn replace(&self, entries: Vec<ReadFileStateEntry>) {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.replace(entries)));
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.keys()))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.len()))
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        FileReadSourceTurn::run(|| self.with_cache_in_source_turn(|cache| cache.is_empty()))
    }
}

impl std::fmt::Debug for SharedFileStateCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cache_snapshot().fmt(f)
    }
}

impl PartialEq for SharedFileStateCache {
    fn eq(&self, other: &Self) -> bool {
        self.same_identity(other) || self.cache_snapshot() == other.cache_snapshot()
    }
}

impl Eq for SharedFileStateCache {}

/// L1 (`FileReadTool fallible source-position state carrier`): CC independently
/// shallow-shared insertion-ordered Set ≙ an Arc-shared short critical section.
#[derive(Clone)]
pub struct SharedOrderedTriggerSet(std::sync::Arc<std::sync::Mutex<indexmap::IndexSet<String>>>);

impl Default for SharedOrderedTriggerSet {
    fn default() -> Self {
        Self::fresh()
    }
}

impl SharedOrderedTriggerSet {
    pub(crate) fn fresh() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(
            indexmap::IndexSet::new(),
        )))
    }

    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn with_set_in_source_turn<R>(
        &self,
        operation: impl FnOnce(&mut indexmap::IndexSet<String>) -> R,
    ) -> R {
        let mut set = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        operation(&mut set)
    }

    pub(crate) fn add(&self, value: String) -> bool {
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.insert(value)))
    }

    pub(crate) fn extend(&self, values: impl IntoIterator<Item = String>) {
        let values = values.into_iter().collect::<Vec<_>>();
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.extend(values)));
    }

    pub(crate) fn snapshot(&self) -> Vec<String> {
        FileReadSourceTurn::run(|| {
            self.with_set_in_source_turn(|set| set.iter().cloned().collect())
        })
    }

    pub(crate) fn clear(&self) {
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.clear()));
    }

    pub(crate) fn is_empty(&self) -> bool {
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.is_empty()))
    }

    pub(crate) fn contains(&self, value: &str) -> bool {
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.contains(value)))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        FileReadSourceTurn::run(|| self.with_set_in_source_turn(|set| set.len()))
    }

    /// L1 live iterator step for CC `for (const path of set) ...; set.clear()`.
    pub(crate) fn next_or_clear(&self, index: usize) -> Option<String> {
        FileReadSourceTurn::run(|| {
            self.with_set_in_source_turn(|set| {
                if let Some(value) = set.get_index(index).cloned() {
                    Some(value)
                } else {
                    set.clear();
                    None
                }
            })
        })
    }
}

impl std::fmt::Debug for SharedOrderedTriggerSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl PartialEq for SharedOrderedTriggerSet {
    fn eq(&self, other: &Self) -> bool {
        self.same_identity(other) || self.snapshot() == other.snapshot()
    }
}

impl Eq for SharedOrderedTriggerSet {}

/// Maps to: CC `ToolUseContext.localDenialTracking` (`Tool.ts:280-283`).
///
/// Shared and mutable because CC's is a plain object reference: `persistDenialState`
/// writes it with `Object.assign(context.localDenialTracking, newState)`
/// (`utils/permissions/permissions.ts:967-968`), and `createSubagentContext` hands
/// the SAME object to a sharing fork while giving an isolated one its own
/// `createDenialTrackingState()` (`utils/forkedAgent.ts:420-422`).
///
/// A plain `Option<DenialTrackingState>` cannot express either half: the state is
/// `Copy`, so the sharing branch would fork the counter, and the permission path
/// only ever holds `&ToolUseContext`, so it could not write one back at all. That
/// is why every call site passed `None` and an isolated subagent's denials landed
/// in the parent's store.
///
/// Same carrier shape as [`SharedOrderedTriggerSet`] above.
#[derive(Clone)]
pub struct SharedDenialTracking(
    std::sync::Arc<
        std::sync::Mutex<crate::utils::permissions::denial_tracking::DenialTrackingState>,
    >,
);

impl SharedDenialTracking {
    pub fn new(state: crate::utils::permissions::denial_tracking::DenialTrackingState) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(state)))
    }

    /// CC reads the object at each use (`permissions.ts:490`, `:556`).
    pub fn get(&self) -> crate::utils::permissions::denial_tracking::DenialTrackingState {
        *self.0.lock().expect("denial tracking lock poisoned")
    }

    /// CC `Object.assign(context.localDenialTracking, newState)` (`:967-968`) —
    /// an in-place write every sharer observes.
    pub fn set(&self, state: crate::utils::permissions::denial_tracking::DenialTrackingState) {
        *self.0.lock().expect("denial tracking lock poisoned") = state;
    }

    fn same_identity(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for SharedDenialTracking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SharedDenialTracking")
            .field(&self.get())
            .finish()
    }
}

impl PartialEq for SharedDenialTracking {
    fn eq(&self, other: &Self) -> bool {
        self.same_identity(other) || self.get() == other.get()
    }
}

impl Eq for SharedDenialTracking {}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUseContext {
    /// Maps to: CC `ToolUseContext.getAppState` / `setAppState` — the store
    /// handle (plus subagent write-isolation flags). Every context has one: a
    /// session's, or the private one it was built with ([`AppStoreRef`]).
    pub app_store: AppStoreRef,
    /// Maps to: CC `ToolUseContext.abortController` (Tool.ts:180).
    pub abort_controller: AbortController,
    /// Rust seam: see [`ToolProgressSink`].
    pub tool_progress_sink: ToolProgressSink,
    /// Maps to: CC `Tool.ts:204` optional notification provider callback.
    pub add_notification: AddNotification,
    /// Maps to CC `ToolUseContext.setResponseLength` / `pushApiMetricsEntry`.
    pub response_length_sink: ResponseLengthSink,
    /// Maps to CC `ToolUseContext.updateFileHistoryState`: installed by the
    /// main thread (REPL, engine), a no-op for every subagent.
    pub update_file_history_state: UpdateFileHistoryState,
    pub stream_mode_sink: StreamModeSink,
    pub on_compact_progress: CompactProgressCallback,
    pub set_sdk_status: SetSdkStatus,
    pub api_metrics_sink: ApiMetricsSink,
    /// Maps to CC `ToolUseContext.setToolJSX` — see [`SetLocalUi`].
    pub set_local_ui: SetLocalUi,
    /// Maps to CC `QueryParams.canUseTool`, the one `canUseTool` the query
    /// and its tools run on: the REPL's (`use_can_use_tool`), print's
    /// (`get_can_use_tool_fn`, which the engine wraps to record denials —
    /// `query_engine.rs#wrapped_can_use_tool`), an in-process teammate's
    /// (`create_in_process_can_use_tool`) or a fork's own. Unset runs the sync
    /// permission path, where an `ask` is a refusal, as it is under print's
    /// bare form (`print.ts:4276-4293`). CC passes it as a parameter (`query()` → `runTools` →
    /// `tool.call` → `runAgent`); here the context carries it, and a
    /// subagent's context, cloned from its parent's, carries the parent's.
    pub can_use_tool: CanUseToolCallback,
    /// Maps to: CC `ToolUseContext.handleElicitation` — see
    /// [`HandleElicitationCallback`].
    pub handle_elicitation: HandleElicitationCallback,
    /// Maps to official `ToolUseContext.messages`, updated by `query.ts` after
    /// compact/collapse and before `runTools(...)`.
    pub messages: Vec<Message>,
    /// Remaining fields in CC `ToolUseContext.options` that are not already
    /// represented by the model/tools/thinking/MCP fields below.
    pub commands: std::sync::Arc<Vec<crate::commands::Command>>,
    pub debug: bool,
    pub verbose: bool,
    pub agent_definitions:
        std::sync::Arc<crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult>,
    pub max_budget_usd: Option<f64>,
    pub custom_system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    /// CC `Tool.ts:175-176` `options.querySource`.
    pub query_source: Option<crate::constants::query_source::QuerySource>,
    pub refresh_tools: RefreshToolsCallback,
    /// Maps to official `ToolUseContext.options.tools`, the active tool
    /// definitions used by orchestration, permission checks, and execution.
    pub tools: Vec<Tool>,
    /// Maps to official `ToolUseContext.options.mainLoopModel`, consumed by
    /// compact/autocompact thresholds and nested agent runtime options.
    pub main_loop_model: Option<String>,
    /// Maps to official `ToolUseContext.options.thinkingConfig`.
    pub thinking_config: Option<crate::utils::thinking::ThinkingConfig>,
    /// Maps to CC `ToolUseContext.options.mcpClients` (`Tool.ts:166`): the
    /// connections captured when the context was built. MCP tools, commands
    /// and the live connection list are `getAppState().mcp`, not options.
    pub mcp_clients: Vec<crate::services::mcp::types::McpServerConnection>,
    /// Maps to CC `ToolUseContext.options.mcpResources` (`Tool.ts:167`).
    pub mcp_resources:
        std::collections::BTreeMap<String, Vec<crate::services::mcp::types::ServerResource>>,
    /// Maps to official `ToolUseContext.options.isNonInteractiveSession`.
    /// Interactive REPL turns keep this false; SDK/headless callers can carry
    /// it through this context without changing query or tool execution
    /// responsibilities.
    pub is_non_interactive_session: bool,
    /// Maps to CC `ToolUseContext.agentId` for agent-scoped queue draining
    /// (`utils/attachments.ts#getAgentPendingMessageAttachments`).
    pub agent_id: Option<String>,
    /// Maps to CC `ToolUseContext.agentType` and `requireCanUseTool`.
    pub agent_type: Option<String>,
    pub require_can_use_tool: bool,
    pub preserve_tool_use_results: bool,
    /// Maps to official `ToolUseContext.queryTracking`, attached by
    /// `query.ts` once per query-loop iteration and carried into tool
    /// execution, hooks, and analytics.
    pub query_tracking: Option<QueryChainTracking>,
    /// Execution-local mirror of the REPL-owned in-progress set, kept so
    /// orchestration/execution can read live tool-use state without a round
    /// trip. Authority is [`Self::set_in_progress_tool_use_ids`]; this field is
    /// only ever written through `mark_in_progress` / `mark_complete`.
    pub in_progress_tool_use_ids: HashSet<String>,
    /// Maps to: CC `Tool.ts:227` `setInProgressToolUseIDs`.
    pub set_in_progress_tool_use_ids: SetInProgressToolUseIds,
    /// Maps to: CC `Tool.ts:224-226` `setHasInterruptibleToolInProgress`.
    pub set_has_interruptible_tool_in_progress: SetHasInterruptibleToolInProgress,
    /// Rust execution-local projection of the tools whose interrupt behavior is
    /// `cancel`.  CC keeps this as `StreamingToolExecutor` state; the context
    /// carries the same state across Rust's cloned actor snapshots.
    pub interruptible_tool_use_ids: HashSet<String>,
    /// Maps to: CC `Tool.ts:215-223` optional trigger Sets.
    /// L1 (`FileReadTool fallible source-position state carrier`): each Set
    /// keeps an independently replaceable shallow-shared identity; `None` is
    /// distinct from a present empty Set.
    pub nested_memory_attachment_triggers: Option<SharedOrderedTriggerSet>,
    /// Maps to: CC `ToolUseContext.loadedNestedMemoryPaths` (`Tool.ts:216-222`),
    /// a `Set<string>` the host owns and every context of a conversation
    /// shares: the REPL's ref (`REPL.tsx:2605`), the engine's field
    /// (`QueryEngine.ts:198`). Nested memory loading adds to it in place and
    /// compact clears it, so the host sees both without anything carried
    /// back. A subagent gets a fresh one (`forkedAgent.ts:383`).
    pub loaded_nested_memory_paths: SharedOrderedTriggerSet,
    pub dynamic_skill_dir_triggers: Option<SharedOrderedTriggerSet>,
    pub discovered_skill_names: HashSet<String>,
    pub tool_decisions: Option<std::collections::HashMap<String, ToolDecision>>,
    pub user_modified: Option<bool>,
    /// Maps to CC `Tool.ts:274` `ToolUseContext.toolUseId` — the id of the
    /// tool_use block this call executes. Set per call by the dispatcher
    /// (`toolExecution.ts:1211` spreads `{...toolUseContext, toolUseId,
    /// userModified}` into `tool.call`); `None` outside a tool call.
    pub tool_use_id: Option<String>,
    /// Maps to CC `ToolUseContext.localDenialTracking` (`Tool.ts:280-283`) —
    /// async subagents whose `setAppState` is a no-op keep a local denial
    /// counter so retries still accumulate (see
    /// `utils/permissions/denialTracking.ts`).
    ///
    /// Shared and mutable, because CC's is: `persistDenialState` writes it with
    /// `Object.assign(context.localDenialTracking, newState)`
    /// (`utils/permissions/permissions.ts:967-968`) — an in-place mutation of an
    /// object the context only holds a reference to — and
    /// `createSubagentContext` hands the SAME object to a sharing fork
    /// (`utils/forkedAgent.ts:420-422`). A plain owned `DenialTrackingState`
    /// would be `Copy`, so the sharing branch would silently fork the counter,
    /// and the permission path only ever holds `&ToolUseContext` so it could
    /// not write one back at all.
    pub local_denial_tracking: Option<SharedDenialTracking>,
    /// Maps to CC `ToolUseContext.fileReadingLimits`; compact/fork consumers
    /// can override either cap independently while inheriting the other.
    pub file_reading_limits: Option<FileReadingLimitsOverride>,
    /// Maps to CC `ToolUseContext.globLimits`; absent in normal interactive
    /// turns, but agent/SDK callers may lower the Glob result count.
    pub glob_limits: Option<GlobLimits>,
    /// Maps to: CC `Tool.ts:181` `ToolUseContext.readFileState`.
    /// L1 (`FileReadTool fallible source-position state carrier`): ordinary
    /// context clones preserve this independent shallow-shared cache identity.
    pub read_file_state: SharedFileStateCache,
    /// Maps to CC `ToolUseContext.contentReplacementState` (`Tool.ts:292`): the
    /// holder's object, which the query loop's tool-result budget updates in
    /// place. Subagent context creation clones it or takes an override.
    pub content_replacement_state:
        Option<crate::utils::tool_result_storage::SharedContentReplacementState>,
    /// Parent's rendered system prompt bytes, frozen at turn start.
    /// Used by fork subagents to share the parent's prompt cache — re-calling
    /// getSystemPrompt() at fork-spawn time can diverge (GrowthBook cold→warm)
    /// and bust the cache. See forkSubagent.ts.
    ///
    /// Maps to: CC `Tool.ts:293-299` `renderedSystemPrompt?: SystemPrompt`.
    /// Written by the per-turn REPL choke point
    /// (`screens/repl.rs#apply_repl_query_turn_context`, CC `REPL.tsx:3750`);
    /// read by fork resume (`resumeAgent.ts:118-119`) and fork spawn
    /// (`AgentTool.tsx:728-729`).
    pub rendered_system_prompt: Option<crate::utils::system_prompt_type::SystemPrompt>,
    /// Maps to CC `ToolUseContext.criticalSystemReminder_EXPERIMENTAL`, consumed
    /// by `utils/attachments.ts#getCriticalSystemReminderAttachment` for agents
    /// that re-inject short safety/task reminders at each continuation.
    pub critical_system_reminder_experimental: Option<String>,
}

impl Default for ToolUseContext {
    fn default() -> Self {
        Self::with_permission_context(ToolPermissionContext::default())
    }
}

impl ToolUseContext {
    /// A context over a store of its own whose state holds
    /// `tool_permission_context` and is otherwise the default — what a caller
    /// with no session store to attach starts from. The permission context is
    /// state: it is read back through [`Self::get_app_state`].
    pub fn with_permission_context(tool_permission_context: ToolPermissionContext) -> Self {
        let tools = crate::tools::get_tools(&tool_permission_context);
        let mut state = crate::state::app_state_store::AppState::default();
        state.set_tool_permission_context(tool_permission_context);
        Self {
            app_store: AppStoreRef {
                store: crate::state::store::AppStore::new(state, None),
                ..AppStoreRef::default()
            },
            abort_controller: AbortController::default(),
            tool_progress_sink: ToolProgressSink::default(),
            add_notification: AddNotification::default(),
            response_length_sink: ResponseLengthSink::default(),
            update_file_history_state: UpdateFileHistoryState::default(),
            stream_mode_sink: StreamModeSink::default(),
            on_compact_progress: CompactProgressCallback::default(),
            set_sdk_status: SetSdkStatus::default(),
            api_metrics_sink: ApiMetricsSink::default(),
            set_local_ui: SetLocalUi::default(),
            can_use_tool: CanUseToolCallback::default(),
            handle_elicitation: HandleElicitationCallback::default(),
            commands: std::sync::Arc::new(Vec::new()),
            debug: false,
            verbose: false,
            agent_definitions: std::sync::Arc::new(
                crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult::default(),
            ),
            max_budget_usd: None,
            custom_system_prompt: None,
            append_system_prompt: None,
            query_source: None,
            refresh_tools: RefreshToolsCallback::default(),
            tools,
            main_loop_model: None,
            thinking_config: None,
            mcp_clients: Vec::new(),
            mcp_resources: std::collections::BTreeMap::new(),
            is_non_interactive_session: false,
            agent_id: None,
            agent_type: None,
            require_can_use_tool: false,
            preserve_tool_use_results: false,
            query_tracking: None,
            messages: Vec::new(),
            in_progress_tool_use_ids: HashSet::new(),
            set_in_progress_tool_use_ids: SetInProgressToolUseIds::default(),
            set_has_interruptible_tool_in_progress: SetHasInterruptibleToolInProgress::default(),
            interruptible_tool_use_ids: HashSet::new(),
            nested_memory_attachment_triggers: Some(SharedOrderedTriggerSet::fresh()),
            loaded_nested_memory_paths: SharedOrderedTriggerSet::fresh(),
            dynamic_skill_dir_triggers: Some(SharedOrderedTriggerSet::fresh()),
            discovered_skill_names: HashSet::new(),
            tool_decisions: None,
            tool_use_id: None,
            user_modified: None,
            local_denial_tracking: None,
            file_reading_limits: None,
            glob_limits: None,
            read_file_state: SharedFileStateCache::fresh(),
            content_replacement_state: None,
            rendered_system_prompt: None,
            critical_system_reminder_experimental: None,
        }
    }

    /// Attach the live AppStore (CC getAppState/setAppState) and capture the
    /// options CC's REPL builds from it. Root contexts only: this resets the
    /// handles through [`AppStoreRef::new`].
    pub fn with_app_store(mut self, store: crate::state::store::AppStore) -> Self {
        let snap = store.get();
        // CC `REPL.tsx:3200-3201` `mcpClients: mergeClients(initialMcpClients,
        // s.mcp.clients)`, `mcpResources: s.mcp.resources`. 2.1.88's
        // `initialMcpClients` is always `[]` (`main.tsx:3511` and every
        // `launchRepl` caller), and `mergeClients` of `[]` is
        // `uniqBy(s.mcp.clients, 'name')` (`useMergedClients.ts:5-13`) over a
        // list whose writers already keep names unique.
        self.mcp_clients = snap.mcp.clients.clone();
        self.mcp_resources = snap.mcp.resources.clone();
        self.verbose = snap.verbose;
        self.agent_definitions = snap.agent_definitions.clone();
        if self.main_loop_model.is_none() {
            // Maps to CC wiring `useMainLoopModel()` into
            // `toolUseContext.options.mainLoopModel` (API-ready full name).
            // AppState may still hold aliases like `opus`.
            self.main_loop_model = Some(crate::hooks::use_main_loop_model::use_main_loop_model(
                snap.main_loop_model.as_deref(),
                snap.main_loop_model_for_session.as_deref(),
            ));
        }
        self.app_store = AppStoreRef::new(store);
        self
    }

    /// Maps to: CC `ToolUseContext.getAppState()`.
    ///
    /// When `app_store.avoid_permission_prompts_overlay` is set, returns a
    /// cloned view with `shouldAvoidPermissionPrompts` forced on (no store write).
    pub fn get_app_state(&self) -> std::sync::Arc<crate::state::app_state_store::AppState> {
        self.app_store.get_app_state()
    }

    /// Maps to: CC wrapping `getAppState` on a context copy —
    ///
    /// ```ts
    /// const previousGetAppState = modifiedContext.getAppState
    /// modifiedContext = {
    ///   ...modifiedContext,
    ///   getAppState() {
    ///     const appState = previousGetAppState()
    ///     return { ...appState, /* the projection */ }
    ///   },
    /// }
    /// ```
    ///
    /// (`tools/SkillTool/SkillTool.ts:779-799`, `:824-836`). The projection
    /// runs on every read, over whatever the previous getter returns at that
    /// moment, so nothing it adds reaches the store.
    pub fn wrap_get_app_state(
        &mut self,
        project: impl Fn(&mut crate::state::app_state_store::AppState) + Send + Sync + 'static,
    ) {
        let previous = self.app_store.clone();
        self.app_store.get_state_override = GetAppStateCallback::new(move || {
            let mut projected = (*previous.get_app_state()).clone();
            project(&mut projected);
            std::sync::Arc::new(projected)
        });
    }

    /// Maps to: CC `ToolUseContext.setAppState(f)`.
    ///
    /// No-op when `app_store.writable` is false (async subagent default).
    /// B3 flip-audit complete: callers whose CC updater is an unconditional
    /// spread stay on this always-Replace form; callers with a CC
    /// `return prev` guard use [`Self::set_app_state_decided`].
    pub fn set_app_state(&self, f: impl FnOnce(&mut crate::state::app_state_store::AppState)) {
        self.app_store.set_app_state(f);
    }

    /// Guard-carrying variant of [`Self::set_app_state`] for callers whose CC
    /// updater has a `return prev` branch (B3 flip-audit): the closure
    /// observes the current root and returns `Same`/`Replace` explicitly.
    /// Same writable gate as `set_app_state`.
    pub fn set_app_state_decided(
        &self,
        updater: impl FnOnce(
            &crate::state::store::AppStateRoot,
        ) -> crate::state::store::UpdateDecision<()>,
    ) {
        self.app_store.set_app_state_decided(updater);
    }

    /// Maps to: CC `toolUseContext.setAppStateForTasks ??
    /// toolUseContext.setAppState` — the field itself is only set by
    /// `createSubagentContext` (`Tool.ts:184-192`), and every reader goes
    /// through that fallback.
    ///
    /// Writes [`AppStoreRef::store_for_tasks`]: this context's store outside
    /// the [`AppStoreRef::writable`] fence, so task registration lands in the
    /// root store even when [`Self::set_app_state`] is a no-op.
    pub fn set_app_state_for_tasks(
        &self,
        f: impl FnOnce(&mut crate::state::app_state_store::AppState),
    ) {
        // B2/B3: same deal as `set_app_state` — always-Replace until the
        // per-caller Same audit at the flip.
        self.app_store.store_for_tasks().replace_with(f);
    }

    /// Maps to CC reading/writing `ToolUseContext.options` as one object in
    /// `createSubagentContext`.
    pub fn options(&self) -> ToolUseContextOptions {
        ToolUseContextOptions {
            commands: self.commands.clone(),
            debug: self.debug,
            verbose: self.verbose,
            main_loop_model: self.main_loop_model.clone(),
            tools: self.tools.clone(),
            thinking_config: self.thinking_config.clone(),
            mcp_clients: self.mcp_clients.clone(),
            mcp_resources: self.mcp_resources.clone(),
            is_non_interactive_session: self.is_non_interactive_session,
            agent_definitions: self.agent_definitions.clone(),
            max_budget_usd: self.max_budget_usd,
            custom_system_prompt: self.custom_system_prompt.clone(),
            append_system_prompt: self.append_system_prompt.clone(),
            query_source: self.query_source.clone(),
            refresh_tools: self.refresh_tools.clone(),
        }
    }

    pub fn apply_options(&mut self, options: ToolUseContextOptions) {
        self.commands = options.commands;
        self.debug = options.debug;
        self.verbose = options.verbose;
        self.main_loop_model = options.main_loop_model;
        self.tools = options.tools;
        self.thinking_config = options.thinking_config;
        self.mcp_clients = options.mcp_clients;
        self.mcp_resources = options.mcp_resources;
        self.is_non_interactive_session = options.is_non_interactive_session;
        self.agent_definitions = options.agent_definitions;
        self.max_budget_usd = options.max_budget_usd;
        self.custom_system_prompt = options.custom_system_prompt;
        self.append_system_prompt = options.append_system_prompt;
        self.query_source = options.query_source;
        self.refresh_tools = options.refresh_tools;
    }

    pub fn with_get_app_state_override(mut self, callback: GetAppStateCallback) -> Self {
        self.app_store.get_state_override = callback;
        self
    }

    pub fn with_response_length_sink(mut self, sink: ResponseLengthSink) -> Self {
        self.response_length_sink = sink;
        self
    }

    pub fn with_api_metrics_sink(mut self, sink: ApiMetricsSink) -> Self {
        self.api_metrics_sink = sink;
        self
    }

    pub fn with_agent_definitions(
        mut self,
        definitions: std::sync::Arc<
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult,
        >,
    ) -> Self {
        self.agent_definitions = definitions;
        self
    }

    pub fn with_messages(mut self, messages: Vec<Message>) -> Self {
        self.messages = messages;
        self
    }

    pub fn with_tools(mut self, tools: Vec<Tool>) -> Self {
        self.tools = tools;
        self
    }

    pub fn with_main_loop_model(mut self, main_loop_model: impl Into<String>) -> Self {
        self.main_loop_model = Some(main_loop_model.into());
        self
    }

    pub fn with_thinking_config(
        mut self,
        thinking_config: Option<crate::utils::thinking::ThinkingConfig>,
    ) -> Self {
        self.thinking_config = thinking_config;
        self
    }

    pub fn with_non_interactive_session(mut self, is_non_interactive_session: bool) -> Self {
        self.is_non_interactive_session = is_non_interactive_session;
        self
    }

    pub fn with_agent_id(mut self, agent_id: Option<String>) -> Self {
        self.agent_id = agent_id;
        self
    }

    pub fn with_query_tracking(mut self, query_tracking: Option<QueryChainTracking>) -> Self {
        self.query_tracking = query_tracking;
        self
    }

    pub fn with_content_replacement_state(
        mut self,
        content_replacement_state: Option<
            crate::utils::tool_result_storage::SharedContentReplacementState,
        >,
    ) -> Self {
        self.content_replacement_state = content_replacement_state;
        self
    }

    /// Explicitly retain all four independently shared Read-visible handles
    /// when a Rust actor adopts a whole context snapshot while workers run.
    pub(crate) fn retain_file_read_handles_from(&mut self, live: &ToolUseContext) {
        self.read_file_state = live.read_file_state.clone();
        self.nested_memory_attachment_triggers = live.nested_memory_attachment_triggers.clone();
        self.loaded_nested_memory_paths = live.loaded_nested_memory_paths.clone();
        self.dynamic_skill_dir_triggers = live.dynamic_skill_dir_triggers.clone();
    }

    pub fn with_critical_system_reminder_experimental(mut self, reminder: Option<String>) -> Self {
        self.critical_system_reminder_experimental = reminder;
        self
    }

    /// Maps to: CC tool execution calling
    /// `setInProgressToolUseIDs(prev => new Set(prev).add(id))` when a tool
    /// starts. The local mirror and the REPL-owned set move together.
    pub fn mark_in_progress(&mut self, tool_use_id: impl Into<String>) {
        self.mark_in_progress_with_behavior(tool_use_id, InterruptBehavior::Block);
    }

    /// Maps to: CC `StreamingToolExecutor.executeTool` adding a tracked tool
    /// and recomputing `hasInterruptibleToolInProgress` from all executing
    /// tools.  The default `mark_in_progress` remains the block behavior for
    /// legacy callers that do not have a tool definition at the call site.
    pub fn mark_in_progress_with_behavior(
        &mut self,
        tool_use_id: impl Into<String>,
        behavior: InterruptBehavior,
    ) {
        let tool_use_id = tool_use_id.into();
        if let Some(set) = self.set_in_progress_tool_use_ids.0.as_ref() {
            set(tool_use_id.as_str(), true);
        }
        self.in_progress_tool_use_ids.insert(tool_use_id.clone());
        if behavior == InterruptBehavior::Cancel {
            self.interruptible_tool_use_ids.insert(tool_use_id.clone());
        } else {
            self.interruptible_tool_use_ids.remove(&tool_use_id);
        }
        self.update_interruptible_tool_state();
    }

    /// Maps to: CC tool execution calling
    /// `setInProgressToolUseIDs(prev => { const next = new Set(prev); next.delete(id); return next })`
    /// when a tool finishes, whether it resolved or errored.
    pub fn mark_complete(&mut self, tool_use_id: &str) {
        if let Some(set) = self.set_in_progress_tool_use_ids.0.as_ref() {
            set(tool_use_id, false);
        }
        self.in_progress_tool_use_ids.remove(tool_use_id);
        self.interruptible_tool_use_ids.remove(tool_use_id);
        self.update_interruptible_tool_state();
    }

    fn update_interruptible_tool_state(&self) {
        let value = !self.in_progress_tool_use_ids.is_empty()
            && self.in_progress_tool_use_ids.len() == self.interruptible_tool_use_ids.len();
        if let Some(set) = self.set_has_interruptible_tool_in_progress.0.as_ref() {
            set(value);
        }
    }
}

// ─── Tool behavior interface ──────────────────────────────────────────────

/// Result of a tool execution.
/// Maps to: CC `Tool.ts` `ToolResult<T>` (:321) —
/// `{ data, newMessages?, contextModifier?, mcpMeta? }`.
///
/// `contextModifier` is carried by the orchestration layer's
/// `services/tools/tool_execution.rs#ToolContextModifier` (its
/// `ToolContextModifierOperation` enum is the typed stand-in for CC's
/// `(context: ToolUseContext) => ToolUseContext` closure). It is NOT a field
/// here: `SkillTool` is the only producer in the tree (`SkillTool.ts:775-839`),
/// and adding a required field to this struct would rewrite every tool's
/// construction site. The producer therefore hands the operation out on its own
/// typed output — `tools/skill_tool/mod.rs#Output::Inline.context_modifier` —
/// and `check_permissions_and_call_tool` reads it at CC's read position
/// (`toolExecution.ts:1400`) into `LocalToolExecutionMessageResult`, pairing it
/// with the tool_use id (`:1465-1470`) on `ToolExecutionResult`. Flipping this
/// to a real field is mechanical once `ToolResult` gains a builder.
///
/// `mcpMeta` is not yet ported.
pub struct ToolResult {
    /// CC `ToolResult.data` — the tool's typed output.
    pub data: ToolOutput,
    /// CC `ToolResult.newMessages` (Tool.ts:323). Preserved by tool
    /// execution and yielded after the primary tool_result; most ports still
    /// return an empty list until their CC side effects are migrated.
    pub new_messages: Vec<crate::types::message::Message>,
}

/// Per-tool output carried in `ToolResult.data`.
/// Maps to: CC per-tool `Tool.outputSchema` types. Tools migrate variant by
/// variant from the transitional `Composed` shape to a real CC-shaped output;
/// each new variant must be cross-reviewed against that tool's CC
/// `outputSchema` and `mapToolResultToToolResultBlockParam`.
pub enum ToolOutput {
    /// Pre-composed result row for non-schema paths: tool execution errors
    /// (CC throws and wraps via `classifyToolError`; this port returns the
    /// composed error row directly) and unported-tool stubs. Every success
    /// path now flows through a typed per-tool variant below.
    Composed {
        content: String,
        status: crate::types::message::ToolResultStatus,
    },
    /// L1 (`FileReadTool fallible source-position state carrier`): the exact
    /// Read-only call envelope approved for the unchanged generic trait bridge.
    /// Generic execution projects it once and never reconstructs Read state or
    /// switches on Read modalities.
    FileReadCall(crate::tools::file_read_tool::FileReadRegistryOutcome),
    /// CC `tools/FileWriteTool/FileWriteTool.ts` outputSchema (:68).
    Write(crate::tools::file_write_tool::WriteOutput),
    /// Rust transport for a post-discovery Write failure. CC throws rather
    /// than producing output-schema data, but its per-context dynamic skill
    /// trigger Set has already been mutated; this carrier preserves that
    /// context effect without presenting a successful typed Write result.
    WriteError(crate::tools::file_write_tool::WriteErrorOutput),
    /// CC `tools/FileEditTool/types.ts` outputSchema (:63).
    Edit(crate::tools::file_edit_tool::EditOutput),
    /// Rust carrier for a post-discovery Edit failure; see `WriteError`.
    EditError(crate::tools::file_edit_tool::EditErrorOutput),
    /// CC `tools/GlobTool/GlobTool.ts` outputSchema (:39).
    Glob(crate::tools::glob_tool::Output),
    /// CC `tools/GrepTool/GrepTool.ts` outputSchema (:144).
    Grep(crate::tools::grep_tool::Output),
    /// CC `tools/BashTool/BashTool.tsx` outputSchema (:439).
    Bash(crate::tools::bash_tool::BashOutput),
    /// CC `tools/PowerShellTool/PowerShellTool.tsx` outputSchema (:310).
    PowerShell(crate::tools::powershell_tool::PowerShellOutput),
    /// CC `tools/TodoWriteTool/TodoWriteTool.ts` outputSchema (:20).
    TodoWrite(crate::tools::todo_write_tool::TodoWriteOutput),
    /// CC `tools/AskUserQuestionTool/AskUserQuestionTool.tsx` outputSchema
    /// (:128).
    AskUserQuestion(crate::tools::ask_user_question_tool::Output),
    /// CC `tools/ConfigTool/ConfigTool.ts` outputSchema (:51).
    Config(crate::tools::config_tool::Output),
    /// CC `tools/RemoteTriggerTool/RemoteTriggerTool.ts` outputSchema (:35).
    RemoteTrigger(crate::tools::remote_trigger_tool::Output),
    /// CC `tools/LSPTool/LSPTool.ts` outputSchema (:76).
    Lsp(crate::tools::lsp_tool::Output),
    /// CC `tools/WebFetchTool/WebFetchTool.ts` outputSchema (:32).
    WebFetch(crate::tools::web_fetch_tool::Output),
    /// CC `tools/WebSearchTool/WebSearchTool.ts` outputSchema (:56).
    WebSearch(crate::tools::web_search_tool::Output),
    /// CC `tools/SkillTool/SkillTool.ts` outputSchema (:301).
    Skill(crate::tools::skill_tool::Output),
    /// CC `tools/AgentTool/AgentTool.tsx` outputSchema (:271).
    Agent(crate::tools::agent_tool::AgentOutput),
    /// CC `tools/EnterPlanModeTool/EnterPlanModeTool.ts` outputSchema (:23).
    EnterPlanMode(crate::tools::enter_plan_mode_tool::Output),
    /// CC `tools/ExitPlanModeTool/ExitPlanModeV2Tool.ts` outputSchema (:84).
    ExitPlanMode(crate::tools::exit_plan_mode_tool::Output),
    /// CC `tools/TaskCreateTool/TaskCreateTool.ts` outputSchema (:22).
    TaskCreate(crate::tools::task_create_tool::TaskCreateOutput),
    /// CC `tools/TaskGetTool/TaskGetTool.ts` outputSchema (:20).
    TaskGet(crate::tools::task_get_tool::TaskGetOutput),
    /// CC `tools/TaskListTool/TaskListTool.ts` outputSchema (:18).
    TaskList(crate::tools::task_list_tool::TaskListOutput),
    /// CC `tools/TaskUpdateTool/TaskUpdateTool.ts` outputSchema (:60).
    TaskUpdate(crate::tools::task_update_tool::TaskUpdateOutput),
    /// CC `tools/BriefTool/BriefTool.ts` outputSchema (:42).
    Brief(crate::tools::brief_tool::BriefOutput),
    /// CC `tools/SyntheticOutputTool/SyntheticOutputTool.ts` output.
    SyntheticOutput(crate::tools::synthetic_output_tool::SyntheticOutput),
    /// CC `tools/SendMessageTool/SendMessageTool.ts` output union (:127).
    SendMessage(crate::tools::send_message_tool::SendMessageOutput),
    /// CC `tools/TeamCreateTool/TeamCreateTool.ts` output type (:48).
    TeamCreate(crate::tools::team_create_tool::TeamCreateOutput),
    /// CC `tools/TeamDeleteTool/TeamDeleteTool.ts` outputSchema (:30).
    TeamDelete(crate::tools::team_delete_tool::TeamDeleteOutput),
    /// CC `tools/ScheduleCronTool/CronCreateTool.ts` outputSchema (:45).
    CronCreate(crate::tools::schedule_cron_tool::CreateOutput),
    /// CC `tools/ScheduleCronTool/CronDeleteTool.ts` outputSchema (:27).
    CronDelete(crate::tools::schedule_cron_tool::DeleteOutput),
    /// CC `tools/ScheduleCronTool/CronListTool.ts` outputSchema (:20).
    CronList(crate::tools::schedule_cron_tool::ListOutput),
    /// CC `tools/EnterWorktreeTool/EnterWorktreeTool.ts` outputSchema (:42).
    EnterWorktree(crate::tools::enter_worktree_tool::Output),
    /// CC `tools/ExitWorktreeTool/ExitWorktreeTool.ts` outputSchema (:47).
    ExitWorktree(crate::tools::exit_worktree_tool::Output),
    /// CC `tools/ToolSearchTool/ToolSearchTool.ts` outputSchema (:37).
    ToolSearch(crate::tools::tool_search_tool::ToolSearchOutput),
    /// CC `tools/TaskStopTool/TaskStopTool.ts` outputSchema (:22).
    TaskStop(crate::tools::task_stop_tool::Output),
    /// CC `tools/TaskOutputTool/TaskOutputTool.tsx` output type (:62).
    TaskOutput(crate::tools::task_output_tool::Output),
    /// CC `tools/NotebookEditTool/NotebookEditTool.ts` outputSchema (:60).
    NotebookEdit(crate::tools::notebook_edit_tool::Output),
    /// CC `tools/ListMcpResourcesTool/ListMcpResourcesTool.ts` outputSchema (:22).
    ListMcpResources(crate::tools::list_mcp_resources_tool::Output),
    /// CC `tools/ReadMcpResourceTool/ReadMcpResourceTool.ts` outputSchema (:22).
    ReadMcpResource(crate::tools::read_mcp_resource_tool::Output),
    /// CC `tools/MCPTool/MCPTool.ts` outputSchema (:16).
    Mcp(crate::tools::mcp_tool::McpOutput),
}

// Mirrors CC `Tool.ts:12` `import type { CanUseToolFn } from
// './hooks/useCanUseTool.js'` — the type is owned by the useCanUseTool
// counterpart; this re-export keeps `Tool.call` signatures referencing it
// through the Tool boundary, as CC does.
pub use crate::hooks::use_can_use_tool::CanUseToolFn;

/// Streaming progress callback.
/// Maps to: CC `Tool.ts` `ToolCallProgress<P>` (:338).
pub type ToolCallProgressFn<'a> = &'a (dyn Fn(crate::types::tools::ToolProgress) + Send + Sync);

/// Maps to: CC `Tool.ts` `ValidationResult` (:95-101).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationResult {
    Ok,
    Error {
        message: String,
        error_code: i32,
    },
    /// Validation itself threw/rejected in CC and must flow through the outer
    /// `Error calling tool (<name>): ...` boundary rather than semantic error
    /// telemetry/code handling.
    Fatal {
        message: String,
    },
}

impl ValidationResult {
    pub fn ok() -> Self {
        Self::Ok
    }

    pub fn error(message: impl Into<String>, error_code: i32) -> Self {
        Self::Error {
            message: message.into(),
            error_code,
        }
    }

    pub fn fatal(message: impl Into<String>) -> Self {
        Self::Fatal {
            message: message.into(),
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// What happens to a running tool when the user submits a new message.
/// Maps to: CC `Tool.ts` `interruptBehavior?(): 'cancel' | 'block'` (:416),
/// consumed by `StreamingToolExecutor.ts:233-241`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptBehavior {
    /// Stop the tool and discard its result.
    Cancel,
    /// Keep running; the new message waits.
    Block,
}

/// Default max result size before tool-result persistence (CC tools that do not
/// set Infinity use 100_000). Maps to CC `Tool.maxResultSizeChars` default usage.
pub const DEFAULT_MAX_RESULT_SIZE_CHARS: usize = 100_000;

/// Sentinel for CC `maxResultSizeChars: Infinity` (e.g. Read) — skip result
/// budget truncation / disk persistence for this tool.
pub const UNBOUNDED_MAX_RESULT_SIZE_CHARS: usize = usize::MAX;

/// Prepared matcher for hook `if` conditions such as `Bash(git *)`.
/// Maps to CC `Tool.preparePermissionMatcher`.
pub type PermissionPatternMatcher = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Maps to: CC `Tool.ts:518-523` — the options object of the REQUIRED
/// `Tool.prompt(options)` interface member, the API-facing tool description
/// rendered lazily at serialization time (`utils/api.ts:169-176`).
///
/// CC field ↔ Rust field:
/// - `getToolPermissionContext: () => Promise<ToolPermissionContext>` →
///   `tool_permission_context`. CC's member is an async factory only because
///   its producer is an async `getAppState()` read (`query.ts:666-669`). Every
///   Rust producer at this boundary is synchronous — the query actor already
///   holds the live projection as a plain value
///   (`query.rs#build_call_model_request` `permission_context`), and the
///   serialization site `build_sdk_message_create_plan` is itself a sync `fn`
///   — so per PORTING.md § Node 异步模型 (the A4 sync-interface leg: no
///   genuinely-async producer exists) the DERIVED faithful shape is a sync
///   borrow of the already-resolved value. Evaluation position is preserved:
///   CC resolves the factory inside the schema-cache miss branch during
///   request assembly; the Rust snapshot is taken in the same request
///   assembly with no await between snapshot and use on the actor path.
/// - `tools: Tools` → `tools` (the FULL request tool list, not the
///   defer-filtered one — `services/api/claude.ts:1231-1239`).
/// - `agents: AgentDefinition[]` → `agents`.
/// - `allowedAgentTypes?: string[]` → `allowed_agent_types`.
#[derive(Clone, Copy)]
pub struct ToolPromptOptions<'a> {
    pub tool_permission_context: &'a ToolPermissionContext,
    pub tools: &'a [crate::types::tools::Tool],
    pub agents: &'a [crate::tools::agent_tool::load_agents_dir::AgentDefinition],
    pub allowed_agent_types: Option<&'a [String]>,
}

/// Behavioral half of the CC `Tool` interface.
/// Maps to: CC `Tool.ts` `Tool` (:362) — `call` (:379),
/// `mapToolResultToToolResultBlockParam` (:557), `renderToolResultMessage`
/// (:566, a React component in CC; a display-payload builder in this port).
///
/// Defaultable methods mirror CC `buildTool` / `TOOL_DEFAULTS` (Tool.ts:748-769):
/// fail-closed for concurrency/read-only; `check_permissions` defers to the
/// general permission system with allow+updatedInput.
pub trait ToolCall: Sync {
    /// Primary tool name (CC `Tool.name`).
    fn name(&self) -> &'static str;

    /// Lookup aliases (CC `Tool.aliases`, Tool.ts:371).
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }

    /// Maps to: CC `Tool.inputSchema` (Tool.ts:394) — the zod schema every
    /// `tool.inputSchema.parse(input)` runs before `tool.checkPermissions`
    /// (`permissions.ts:606`, `:1119`, `:1215`). Required, as CC's field is:
    /// a plain `z.object` strips unknown keys there, which the JSON Schema
    /// projection the model sees (`additionalProperties: false`) cannot
    /// express.
    ///
    /// CC also lets one instance override it: the hook StructuredOutput tool
    /// (`hookHelpers.ts:40-43`), carried as
    /// `types::tools::Tool::input_zod_schema`. Only the execution parse and
    /// the rule-only recheck hold that instance; the primary and acceptEdits
    /// permission sites have the name alone and parse with this registry
    /// schema, which for StructuredOutput is the passthrough object — the
    /// override has already been enforced by the execution parse there.
    fn input_schema(&self) -> &'static crate::utils::zod::Schema;

    /// Maps to: CC `Tool.ts:378-394`, where behavior methods receive
    /// `z.infer<Input>` from the Tool's `inputSchema`. Rust stores API JSON
    /// Schema separately, so this L1 adapter carries only the schema's parsed
    /// data projection; each invocation owner performs its own parse step.
    fn normalize_input(&self, args: &serde_json::Value) -> serde_json::Value {
        args.clone()
    }

    /// Context-aware projection of CC `utils/api.ts#normalizeToolInput`.
    /// Most schemas only need the context-free semantic parser above; Edit
    /// additionally reads its cwd-scoped file for de-sanitization.
    fn normalize_input_with_context(
        &self,
        args: &serde_json::Value,
        _context: &ToolUseContext,
    ) -> serde_json::Value {
        self.normalize_input(args)
    }

    /// Maps to optional CC `Tool.inputsEquivalent(a, b)`. `None` means the
    /// tool has no semantic comparator and interactive updates are not marked
    /// as user-modified.
    fn inputs_equivalent(
        &self,
        _left: &serde_json::Value,
        _right: &serde_json::Value,
        _context: &ToolUseContext,
    ) -> Result<Option<bool>, String> {
        Ok(None)
    }

    /// Maps to: CC `Tool.backfillObservableInput(input, context)`.
    ///
    /// This is deliberately separate from `normalize_input`: backfilled input
    /// is observed by validation, hooks, permissions, and UI while CC normally
    /// calls the tool body with the original model input. The execution owner
    /// carries that distinction through its `callInput` seam.
    fn backfill_observable_input(
        &self,
        args: &serde_json::Value,
        _context: &ToolUseContext,
    ) -> serde_json::Value {
        args.clone()
    }

    /// Maps to: CC `Tool.isEnabled()` (default true).
    fn is_enabled(&self) -> bool {
        true
    }

    /// Maps to: CC `Tool.ts` `isConcurrencySafe(input)` (default false).
    /// `runTools(...)` uses this per-tool seam when building concurrent
    /// read-only batches instead of owning tool-specific knowledge itself.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        false
    }

    /// Maps to CC `Tool.isSearchOrReadCommand(...)`.
    fn is_search_or_read_command(&self, _args: &serde_json::Value) -> Option<SearchOrReadCommand> {
        None
    }

    /// Maps to: CC `Tool.isReadOnly(input)` (default false — assume writes).
    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        false
    }

    /// Maps to: CC `Tool.isDestructive?(input)` (default false).
    fn is_destructive(&self, _args: &serde_json::Value) -> bool {
        false
    }

    /// Maps to: CC `Tool.interruptBehavior?()` (Tool.ts:416). CC treats an
    /// unimplemented method — and a throwing one — as `'block'`
    /// (`StreamingToolExecutor.ts:233-241`).
    fn interrupt_behavior(&self) -> InterruptBehavior {
        InterruptBehavior::Block
    }

    /// Maps to: CC `Tool.isOpenWorld?(input)` (Tool.ts:434). Every consumer
    /// reads it as `tool.isOpenWorld?.({}) ?? false` (`cli/print.ts:1662`,
    /// `components/mcp/MCPToolListView.tsx:46`); MCP tools source it from
    /// `annotations.openWorldHint` (`services/mcp/client.ts:1807-1809`).
    fn is_open_world(&self, _args: &serde_json::Value) -> bool {
        false
    }

    /// Maps to: CC `Tool.requiresUserInteraction?()` (default false).
    /// When true, bypassPermissions must still prompt (CC permissions.ts 1e / 1f).
    fn requires_user_interaction(&self) -> bool {
        false
    }

    /// Maps to: CC `Tool.searchHint` — keyword string for ToolSearch.
    fn search_hint(&self) -> Option<&'static str> {
        None
    }

    /// Maps to: CC `Tool.userFacingName(input)` (Tool.ts:524). `buildTool`
    /// fills the default with `() => def.name` (Tool.ts:789), which overrides
    /// the `''` in `TOOL_DEFAULTS`.
    fn user_facing_name(&self, _args: Option<&serde_json::Value>) -> String {
        self.name().to_string()
    }

    /// Maps to: CC `Tool.isTransparentWrapper?()` (Tool.ts:533), read as
    /// `tool.isTransparentWrapper?.() ?? false`
    /// (`AssistantToolUseMessage.tsx:96`). A wrapper delegates all rendering to
    /// its progress handler and shows no chrome of its own.
    fn is_transparent_wrapper(&self) -> bool {
        false
    }

    /// Short summary of this tool use for compact views.
    /// Maps to: CC `Tool.getToolUseSummary?(input)` (Tool.ts:539), an
    /// optional interface hook with three cross-tool consumers:
    /// `toolHooks.ts:475` (pre-tool hook payload), `structuredIO.ts:105`
    /// (requires_action description fallback chain), and
    /// `AgentTool/UI.tsx:1110` (collapsed subagent progress).
    fn get_tool_use_summary(&self, _args: &serde_json::Value) -> Option<String> {
        None
    }

    /// Maps to CC `Tool.getActivityDescription?(input)`.
    fn get_activity_description(&self, _args: &serde_json::Value) -> Option<String> {
        None
    }

    /// Maps to: CC `Tool.prompt(options)` (Tool.ts:518-523) — the REQUIRED
    /// model/API-facing tool description, rendered lazily per request and
    /// consumed only at serialization sites (`utils/api.ts:171`,
    /// `utils/toolSearch.ts:350`, `utils/analyzeContext.ts:652`,
    /// `entrypoints/mcp.ts:85`; quoted census:
    /// `rg -n "\.prompt\(" ../rebuild/src` outside `tools/`).
    ///
    /// `tool` is CC's `this`: CC `prompt` is an instance method on the tool
    /// object, and this port splits CC's tool object into wire metadata
    /// (`types::tools::Tool`, the instance) plus this process-wide behavior
    /// singleton. Instance-bound prompts must read the instance:
    /// - MCP tools return their (truncated) server-provided description
    ///   (`services/mcp/client.ts:1789-1794`), stored in `Tool.description`;
    /// - `StructuredOutput` instances carry a per-instance override
    ///   (`utils/hooks/hookHelpers.ts:60-63` spreads the base tool and
    ///   replaces `prompt()`), also stored in `Tool.description`.
    /// Constant-return tools (the other ~38, e.g. `GlobTool.ts:143`,
    /// `ConfigTool.ts:74`) ignore both parameters and forward to the same
    /// source their schema constructor renders eagerly.
    ///
    /// Async ruling: sync `fn` — see [`ToolPromptOptions`] for the tier
    /// evidence (every producer of every option value resolves synchronously
    /// at this boundary).
    fn prompt(&self, tool: &crate::types::tools::Tool, options: &ToolPromptOptions<'_>) -> String;

    /// Short, input-derived line the permission dialog shows for this tool use
    /// — distinct from `prompt()`, which is the model-facing tool description
    /// this port stores in `types::tools::Tool::description`.
    /// Maps to: CC `Tool.description(input, options)` (Tool.ts:386-393), read
    /// at `useCanUseTool.tsx:138` and `swarm/inProcessRunner.ts:185`.
    ///
    /// `TOOL_DEFAULTS` (Tool.ts:757-769) has no entry for it: `ToolDef` makes
    /// it required, so CC has no fallback and an owner that has not ported its
    /// copy contributes nothing. Only Bash, WebSearch and WebFetch read the
    /// input; the other 32 return a constant, and none reads the `options` bag.
    fn description(&self, _args: &serde_json::Value) -> String {
        String::new()
    }

    /// Maps to: CC `Tool.maxResultSizeChars`. Use
    /// [`UNBOUNDED_MAX_RESULT_SIZE_CHARS`] for Infinity (Read).
    fn max_result_size_chars(&self) -> usize {
        DEFAULT_MAX_RESULT_SIZE_CHARS
    }

    /// Maps to: CC `Tool.shouldDefer` (default false).
    fn should_defer(&self) -> bool {
        false
    }

    /// Maps to: CC `Tool.validateInput?(input, context)`.
    /// Default: always valid (schema validation runs earlier in tool_execution).
    fn validate_input(
        &self,
        _args: &serde_json::Value,
        _context: &ToolUseContext,
    ) -> ValidationResult {
        ValidationResult::Ok
    }

    /// Maps to: CC `Tool.checkPermissions(input, context)` (default allow +
    /// updatedInput — defer to general permission system / TOOL_DEFAULTS).
    fn check_permissions(
        &self,
        args: &serde_json::Value,
        _context: &ToolUseContext,
    ) -> crate::utils::permissions::permission_result::PermissionResult {
        crate::utils::permissions::permission_result::PermissionResult::Allow {
            updated_input: Some(args.clone()),
            user_modified: None,
            decision_reason: None,
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        }
    }

    /// Maps to: CC `Tool.getPath?(input)` — file path tools override.
    fn get_path(&self, _args: &serde_json::Value) -> Option<String> {
        None
    }

    /// Maps to: CC `Tool.toAutoClassifierInput(input)` (default '' = skip).
    fn to_auto_classifier_input(&self, _args: &serde_json::Value) -> String {
        String::new()
    }

    /// Maps to CC `Tool.preparePermissionMatcher?(input)`. The returned
    /// closure is prepared once per hook event and then evaluated for each
    /// configured hook `if` condition.
    fn prepare_permission_matcher(
        &self,
        _args: &serde_json::Value,
    ) -> Option<PermissionPatternMatcher> {
        None
    }

    /// Execute a permitted tool use.
    /// Maps to: CC `Tool.call(args, context, canUseTool, parentMessage,
    /// onProgress)` (Tool.ts:379-385).
    /// `request` is a Rust seam carrying tool_use_id and the raw permission
    /// payload (CC threads `toolUseId` through `context`).
    /// TODO(parity): several ports still re-parse `request` instead of
    /// consuming `args`, and most ports do not yet consume
    /// `can_use_tool`/`parent_message`/`on_progress`.
    /// Async seam: CC `call` is async and can stream progress; this port
    /// returns a boxed future (tool bodies are still synchronous — real
    /// streaming lands with the StreamingToolExecutor port).
    #[allow(clippy::too_many_arguments)]
    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        request: &'a crate::types::permissions::PermissionRequest,
        context: &'a ToolUseContext,
        can_use_tool: Option<CanUseToolFn<'a>>,
        parent_message: Option<&'a crate::types::message::AssistantMessage>,
        on_progress: Option<ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, ToolResult>;

    /// Map the tool output to the model-visible `tool_result` block content.
    /// Maps to: CC `Tool.mapToolResultToToolResultBlockParam(content,
    /// toolUseID)` (Tool.ts:557). Returns (content, status) — status carries
    /// CC `ToolResultBlockParam.is_error`.
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            other => (
                format!(
                    "<tool_use_error>tool output variant not handled by this \
                     tool's result mapper: {}</tool_use_error>",
                    output_variant_name(other)
                ),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// The raw per-tool output CC records as `toolUseResult` on the user
    /// message (`toolExecution.ts` attaches the tool's typed output object
    /// verbatim; render consumes it via `outputSchema.safeParse`).
    ///
    /// `None` means the tool records no output at all. CC always records
    /// something, so a tool whose success rows should render must return
    /// `Some` — the render layer treats a missing raw as "render nothing"
    /// (`UserToolSuccessMessage.tsx:72`).
    fn tool_use_result(&self, _data: &ToolOutput) -> Option<serde_json::Value> {
        None
    }

    /// Flattened text of what the transcript-mode result render shows, for the
    /// transcript search index.
    /// Maps to: CC `Tool.extractSearchText?(out)` (Tool.ts:599). The optionality
    /// is load-bearing at the consumer (`Messages.tsx:896-901`): `None` is "tool
    /// didn't implement it" and keeps the `renderableSearchText` field-name
    /// heuristic, while `Some("")` is the tool declaring it has nothing to index
    /// (`FileReadTool.ts:414-416`, `WebSearchTool.ts:229-234`).
    fn extract_search_text(&self, _data: &ToolOutput) -> Option<String> {
        None
    }

    /// Whether the non-verbose render of this output is truncated, gating
    /// fullscreen click-to-expand.
    /// Maps to: CC `Tool.isResultTruncated?(output)` (Tool.ts:615), read as
    /// `tool?.isResultTruncated?.(...) ?? false` (`Messages.tsx:759`).
    fn is_result_truncated(&self, _data: &ToolOutput) -> bool {
        false
    }
}

fn output_variant_name(output: &ToolOutput) -> &'static str {
    match output {
        ToolOutput::Composed { .. } => "Composed",
        ToolOutput::FileReadCall(_) => "FileReadCall",
        ToolOutput::Write(_) => "Write",
        ToolOutput::WriteError(_) => "WriteError",
        ToolOutput::Edit(_) => "Edit",
        ToolOutput::EditError(_) => "EditError",
        ToolOutput::Glob(_) => "Glob",
        ToolOutput::Grep(_) => "Grep",
        ToolOutput::Bash(_) => "Bash",
        ToolOutput::PowerShell(_) => "PowerShell",
        ToolOutput::TodoWrite(_) => "TodoWrite",
        ToolOutput::AskUserQuestion(_) => "AskUserQuestion",
        ToolOutput::Config(_) => "Config",
        ToolOutput::RemoteTrigger(_) => "RemoteTrigger",
        ToolOutput::Lsp(_) => "Lsp",
        ToolOutput::WebFetch(_) => "WebFetch",
        ToolOutput::WebSearch(_) => "WebSearch",
        ToolOutput::Skill(_) => "Skill",
        ToolOutput::Agent(_) => "Agent",
        ToolOutput::EnterPlanMode(_) => "EnterPlanMode",
        ToolOutput::ExitPlanMode(_) => "ExitPlanMode",
        ToolOutput::TaskCreate(_) => "TaskCreate",
        ToolOutput::TaskGet(_) => "TaskGet",
        ToolOutput::TaskList(_) => "TaskList",
        ToolOutput::TaskUpdate(_) => "TaskUpdate",
        ToolOutput::Brief(_) => "Brief",
        ToolOutput::SendMessage(_) => "SendMessage",
        ToolOutput::TeamCreate(_) => "TeamCreate",
        ToolOutput::TeamDelete(_) => "TeamDelete",
        ToolOutput::CronCreate(_) => "CronCreate",
        ToolOutput::CronDelete(_) => "CronDelete",
        ToolOutput::CronList(_) => "CronList",
        ToolOutput::EnterWorktree(_) => "EnterWorktree",
        ToolOutput::ExitWorktree(_) => "ExitWorktree",
        ToolOutput::ToolSearch(_) => "ToolSearch",
        ToolOutput::TaskStop(_) => "TaskStop",
        ToolOutput::TaskOutput(_) => "TaskOutput",
        ToolOutput::NotebookEdit(_) => "NotebookEdit",
        ToolOutput::ListMcpResources(_) => "ListMcpResources",
        ToolOutput::ReadMcpResource(_) => "ReadMcpResource",
        ToolOutput::Mcp(_) => "Mcp",
        ToolOutput::SyntheticOutput(_) => "SyntheticOutput",
    }
}

/// Test support: a context's permission state, editable in place. The edit
/// lands in the context's store when the guard goes out of scope.
#[cfg(test)]
pub(crate) struct ToolPermissionContextEdit<'a> {
    store: &'a crate::state::store::AppStore,
    value: ToolPermissionContext,
}

#[cfg(test)]
impl std::ops::Deref for ToolPermissionContextEdit<'_> {
    type Target = ToolPermissionContext;

    fn deref(&self) -> &ToolPermissionContext {
        &self.value
    }
}

#[cfg(test)]
impl std::ops::DerefMut for ToolPermissionContextEdit<'_> {
    fn deref_mut(&mut self) -> &mut ToolPermissionContext {
        &mut self.value
    }
}

#[cfg(test)]
impl Drop for ToolPermissionContextEdit<'_> {
    fn drop(&mut self) {
        let value = std::mem::take(&mut self.value);
        self.store
            .replace_with(|state| state.set_tool_permission_context(value));
    }
}

/// Test support: the MCP state a context sees, editable in place. When the
/// guard goes out of scope the edit lands in the context's store
/// (`AppState.mcp`) and its clients and resources are captured on the
/// context, as building the context over that store does
/// (`ToolUseContext::with_app_store`).
#[cfg(test)]
pub(crate) struct McpStateEdit<'a> {
    context: &'a mut ToolUseContext,
    value: crate::state::app_state_store::McpState,
}

#[cfg(test)]
impl std::ops::Deref for McpStateEdit<'_> {
    type Target = crate::state::app_state_store::McpState;

    fn deref(&self) -> &crate::state::app_state_store::McpState {
        &self.value
    }
}

#[cfg(test)]
impl std::ops::DerefMut for McpStateEdit<'_> {
    fn deref_mut(&mut self) -> &mut crate::state::app_state_store::McpState {
        &mut self.value
    }
}

#[cfg(test)]
impl Drop for McpStateEdit<'_> {
    fn drop(&mut self) {
        let value = std::mem::take(&mut self.value);
        self.context.mcp_clients = value.clients.clone();
        self.context.mcp_resources = value.resources.clone();
        self.context
            .app_store
            .store
            .replace_with(|state| state.mcp = std::sync::Arc::new(value));
    }
}

#[cfg(test)]
impl ToolUseContext {
    /// Test support: set up this context's permission state field by field,
    /// e.g. `context.tool_permission_context_mut().mode = PermissionMode::Plan`.
    pub(crate) fn tool_permission_context_mut(&self) -> ToolPermissionContextEdit<'_> {
        ToolPermissionContextEdit {
            store: &self.app_store.store,
            value: (*self.app_store.store.get().tool_permission_context).clone(),
        }
    }

    /// Test support: set up the MCP state this context sees, e.g.
    /// `context.mcp_state_mut().commands.push(command)`.
    pub(crate) fn mcp_state_mut(&mut self) -> McpStateEdit<'_> {
        let value = (*self.app_store.store.get().mcp).clone();
        McpStateEdit {
            context: self,
            value,
        }
    }

    /// Test support: the session's `fastMode` (`AppState.fastMode`), set in
    /// this context's store.
    pub(crate) fn with_fast_mode(self, fast_mode: bool) -> Self {
        self.app_store
            .store
            .replace_with(|state| state.fast_mode = fast_mode);
        self
    }

    /// Test support: the session's `effortValue` (`AppState.effortValue`), set
    /// in this context's store.
    pub(crate) fn with_effort_value(
        self,
        effort_value: Option<crate::utils::effort::EffortValue>,
    ) -> Self {
        self.app_store
            .store
            .replace_with(|state| state.effort_value = effort_value);
        self
    }

    /// Test support: [`Self::mcp_state_mut`] as a builder step.
    pub(crate) fn with_mcp_state(
        mut self,
        mcp_state: crate::state::app_state_store::McpState,
    ) -> Self {
        *self.mcp_state_mut() = mcp_state;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::query_helpers::{ReadFileStateEntry, ReadFileStateSource};

    #[test]
    fn source_keyed_permission_context_serde_round_trips_all_eight_sources() {
        use crate::types::permissions::{PermissionRuleSource, PermissionRuleValue};

        let mut context = ToolPermissionContext::default();
        for source in [
            PermissionRuleSource::UserSettings,
            PermissionRuleSource::ProjectSettings,
            PermissionRuleSource::LocalSettings,
            PermissionRuleSource::FlagSettings,
            PermissionRuleSource::PolicySettings,
            PermissionRuleSource::CliArg,
            PermissionRuleSource::Command,
            PermissionRuleSource::Session,
        ] {
            context.always_allow_rules.insert(
                source,
                vec![PermissionRuleValue::new(format!("Tool{source:?}"), None)],
            );
        }
        context.stripped_dangerous_rules = Some(context.always_allow_rules.clone());

        let value = serde_json::to_value(&context).unwrap();
        let allow = value["always_allow_rules"].as_object().unwrap();
        for key in [
            "userSettings",
            "projectSettings",
            "localSettings",
            "flagSettings",
            "policySettings",
            "cliArg",
            "command",
            "session",
        ] {
            assert!(allow.contains_key(key), "missing source key {key}");
            assert!(value["stripped_dangerous_rules"].get(key).is_some());
        }
        let restored: ToolPermissionContext = serde_json::from_value(value).unwrap();
        assert_eq!(restored, context);
    }

    #[test]
    fn abort_controller_child_observes_parent_abort() {
        let parent = AbortController::default();
        let child = AbortController::child_of(parent.clone());

        assert!(!child.is_aborted());
        parent.abort();
        assert!(child.is_aborted());
    }

    #[test]
    fn abort_controller_sdk_signal_aborts_with_controller() {
        let controller = AbortController::default();
        let signal = controller.signal();
        assert!(!signal.is_aborted());
        controller.abort();
        assert!(signal.is_aborted());
        assert!(controller.is_aborted());
    }

    #[test]
    fn abort_controller_sdk_signal_is_cached_per_controller() {
        let controller = AbortController::default();
        let a = controller.signal();
        let b = controller.signal();
        // Same underlying watch channel: abort one view, both observe.
        assert!(!a.is_aborted());
        assert!(!b.is_aborted());
        controller.abort();
        assert!(a.is_aborted());
        assert!(b.is_aborted());
    }

    #[test]
    fn abort_controller_parent_abort_cancels_child_sdk_signal() {
        let parent = AbortController::default();
        let child = AbortController::child_of(parent.clone());
        let signal = child.signal();
        assert!(!signal.is_aborted());
        parent.abort();
        assert!(signal.is_aborted());
        assert!(child.is_aborted());
    }

    /// CC `createChildAbortController` (`utils/abortController.ts:68-99`)
    /// passes an abort down level by level, so a request made on a
    /// grandchild's signal is cancelled by the root's abort — the foreground
    /// subagent's request, several levels below the turn the user stops.
    #[test]
    fn abort_controller_root_abort_cancels_a_grandchild_sdk_signal() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        let grandchild = AbortController::child_of(child.clone());
        let great_grandchild = AbortController::child_of(grandchild.clone());
        let signals = [grandchild.signal(), great_grandchild.signal()];
        assert!(signals.iter().all(|signal| !signal.is_aborted()));
        root.abort_with_reason("interrupt");
        assert!(signals.iter().all(anthropic_sdk::AbortSignal::is_aborted));
    }

    /// CC's child signal exists from construction, so an ancestor's abort has
    /// already aborted it (`propagateAbort`); the port creates the SDK signal
    /// on first use, so one first taken after an ancestor aborted must start
    /// aborted.
    #[test]
    fn abort_controller_sdk_signal_taken_after_an_ancestor_abort_starts_aborted() {
        let root = AbortController::default();
        let grandchild = AbortController::child_of(AbortController::child_of(root.clone()));
        root.abort();
        assert!(grandchild.signal().is_aborted());
    }

    /// A controller whose signal was taken leaves nothing behind on its
    /// ancestors once its last clone is gone, so a long-lived ancestor does not
    /// gather its descendants' listeners. CC's parent holds the child weakly
    /// and drops its handler when the child aborts (`:80-96`); the port drops
    /// it with the controller (see [`AbortController::signal`]).
    #[test]
    fn dropped_controller_leaves_no_sdk_signal_listener_on_its_ancestors() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        let grandchild = AbortController::child_of(child.clone());
        let signal = grandchild.signal();
        let clone = grandchild.clone();
        assert_eq!(root.listeners.lock().unwrap().len(), 1);
        assert_eq!(child.listeners.lock().unwrap().len(), 1);

        drop(grandchild);
        assert_eq!(root.listeners.lock().unwrap().len(), 1, "a clone remains");
        drop(clone);
        assert!(root.listeners.lock().unwrap().is_empty());
        assert!(child.listeners.lock().unwrap().is_empty());
        // What this pins is the cleanup, not a contract: a caller holds a
        // clone of the controller while it uses the signal.
        root.abort();
        assert!(!signal.is_aborted(), "the released listener is gone");
    }

    fn recording_listener(
        controller: &AbortController,
    ) -> (AbortListener, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&heard);
        let listener = controller
            .add_abort_listener(move |reason| sink.lock().unwrap().push(reason.to_string()));
        (listener, heard)
    }

    /// CC `createChildAbortController` propagates a parent's abort into its
    /// children while the parent's `abort()` runs, so a grandchild signal's
    /// `'abort'` listener has run by the time that call returns — once.
    #[test]
    fn abort_listener_on_a_grandchild_runs_inside_the_root_abort_once() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        let grandchild = AbortController::child_of(child.clone());
        let (_listener, heard) = recording_listener(&grandchild);

        root.abort_with_reason("user-cancel");
        assert_eq!(*heard.lock().unwrap(), ["user-cancel"]);

        child.abort();
        grandchild.abort();
        assert_eq!(heard.lock().unwrap().len(), 1);
    }

    #[test]
    fn abort_listener_runs_for_the_nearest_abort_with_its_reason() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        let grandchild = AbortController::child_of(child.clone());
        let (_listener, heard) = recording_listener(&grandchild);

        child.abort_with_reason("interrupt");
        root.abort();
        assert_eq!(*heard.lock().unwrap(), ["interrupt"]);
    }

    /// DOM: a listener added to a signal that has already aborted never runs.
    #[test]
    fn abort_listener_added_after_the_abort_does_not_run() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        root.abort();
        let (_listener, heard) = recording_listener(&child);
        child.abort();
        assert!(heard.lock().unwrap().is_empty());
    }

    /// CC `removeEventListener`: dropping the registration takes the listener
    /// off every controller it was registered on.
    #[test]
    fn dropped_abort_listener_leaves_no_entry_behind() {
        let root = AbortController::default();
        let child = AbortController::child_of(root.clone());
        let (listener, heard) = recording_listener(&child);
        assert_eq!(root.listeners.lock().unwrap().len(), 1);
        assert_eq!(child.listeners.lock().unwrap().len(), 1);

        drop(listener);
        assert!(root.listeners.lock().unwrap().is_empty());
        assert!(child.listeners.lock().unwrap().is_empty());
        root.abort();
        assert!(heard.lock().unwrap().is_empty());
    }

    #[test]
    fn tool_use_context_carries_messages_for_query_view() {
        let messages = vec![Message::User(crate::types::message::UserMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "messagesForQuery".to_string().into(),
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        })];

        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_messages(messages.clone());

        assert_eq!(context.messages, messages);
        assert!(crate::utils::permissions::permission_mode::is_default_mode(
            context.get_app_state().tool_permission_context.mode
        ));
        assert!(context.tools.iter().any(|tool| tool.name == "Bash"));
    }

    #[test]
    fn tool_use_context_carries_active_tools_like_official_options() {
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_tools(vec![crate::tools::file_read_tool::file_read_tool_schema()])
            .with_non_interactive_session(true);

        assert_eq!(context.tools.len(), 1);
        assert_eq!(context.tools[0].name, "Read");
        assert!(context.is_non_interactive_session);
    }

    #[test]
    fn file_read_context_clone_shares_each_identity_independently() {
        let context = ToolUseContext::default();
        let cloned = context.clone();
        assert!(
            context
                .read_file_state
                .same_identity(&cloned.read_file_state)
        );
        assert!(
            context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .same_identity(cloned.nested_memory_attachment_triggers.as_ref().unwrap())
        );
        assert!(
            context
                .loaded_nested_memory_paths
                .same_identity(&cloned.loaded_nested_memory_paths)
        );
        assert!(
            context
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .same_identity(cloned.dynamic_skill_dir_triggers.as_ref().unwrap())
        );
    }

    #[test]
    fn file_read_handles_support_source_constructor_identity_matrix() {
        let context = ToolUseContext::default();

        // QueryEngine/REPL shape: same cache with fresh trigger Sets.
        let mut same_cache_fresh_sets = context.clone();
        same_cache_fresh_sets.nested_memory_attachment_triggers = context
            .nested_memory_attachment_triggers
            .as_ref()
            .map(|_| SharedOrderedTriggerSet::fresh());
        same_cache_fresh_sets.dynamic_skill_dir_triggers = context
            .dynamic_skill_dir_triggers
            .as_ref()
            .map(|_| SharedOrderedTriggerSet::fresh());
        assert!(
            context
                .read_file_state
                .same_identity(&same_cache_fresh_sets.read_file_state)
        );
        assert!(
            !context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .same_identity(
                    same_cache_fresh_sets
                        .nested_memory_attachment_triggers
                        .as_ref()
                        .unwrap()
                )
        );
        assert!(
            !context
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .same_identity(
                    same_cache_fresh_sets
                        .dynamic_skill_dir_triggers
                        .as_ref()
                        .unwrap()
                )
        );

        // MagicDocs shape: cloned cache contents with inherited Set identities.
        let mut cloned_cache_inherited_sets = context.clone();
        cloned_cache_inherited_sets.read_file_state = context.read_file_state.cloned_contents();
        assert!(
            !context
                .read_file_state
                .same_identity(&cloned_cache_inherited_sets.read_file_state)
        );
        assert!(
            context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .same_identity(
                    cloned_cache_inherited_sets
                        .nested_memory_attachment_triggers
                        .as_ref()
                        .unwrap()
                )
        );
        assert!(
            context
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .same_identity(
                    cloned_cache_inherited_sets
                        .dynamic_skill_dir_triggers
                        .as_ref()
                        .unwrap()
                )
        );
    }

    #[test]
    fn file_read_source_turn_serializes_cross_field_commits() {
        let context = std::sync::Arc::new(ToolUseContext::default());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let first = std::sync::Arc::clone(&context);
        let first_thread = std::thread::spawn(move || {
            FileReadSourceTurn::run(|| {
                first.read_file_state.with_cache_in_source_turn(|cache| {
                    cache.set_entry(ReadFileStateEntry {
                        path: "/tmp/first".to_string(),
                        content: Some("first".to_string()),
                        timestamp_ms: Some(1),
                        offset: Some(serde_json::json!(1)),
                        limit: None,
                        is_partial_view: false,
                        source: ReadFileStateSource::Read,
                    });
                });
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                first
                    .nested_memory_attachment_triggers
                    .as_ref()
                    .unwrap()
                    .with_set_in_source_turn(|set| {
                        set.insert("/tmp/first".to_string());
                    });
            });
        });
        entered_rx.recv().unwrap();

        let second = std::sync::Arc::clone(&context);
        let second_thread = std::thread::spawn(move || {
            FileReadSourceTurn::run(|| {
                second.read_file_state.with_cache_in_source_turn(|cache| {
                    cache.set_entry(ReadFileStateEntry {
                        path: "/tmp/second".to_string(),
                        content: Some("second".to_string()),
                        timestamp_ms: Some(2),
                        offset: Some(serde_json::json!(1)),
                        limit: None,
                        is_partial_view: false,
                        source: ReadFileStateSource::Read,
                    });
                });
                second
                    .nested_memory_attachment_triggers
                    .as_ref()
                    .unwrap()
                    .with_set_in_source_turn(|set| {
                        set.insert("/tmp/second".to_string());
                    });
            });
        });
        release_tx.send(()).unwrap();
        first_thread.join().unwrap();
        second_thread.join().unwrap();

        assert_eq!(
            context
                .read_file_state
                .snapshot()
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            vec!["/tmp/first", "/tmp/second"]
        );
        assert_eq!(
            context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .snapshot(),
            vec!["/tmp/first", "/tmp/second"]
        );
    }

    #[test]
    fn file_read_source_turn_recovers_after_panic_without_poisoning_later_operations() {
        let panic = std::panic::catch_unwind(|| {
            FileReadSourceTurn::run(|| panic!("source-turn sentinel"));
        });
        assert!(panic.is_err());

        let context = ToolUseContext::default();
        context
            .nested_memory_attachment_triggers
            .as_ref()
            .unwrap()
            .add("after-panic".to_string());
        assert!(
            context
                .nested_memory_attachment_triggers
                .as_ref()
                .unwrap()
                .contains("after-panic")
        );
    }

    #[test]
    fn file_read_source_turn_reentry_panics_without_poisoning_later_operations() {
        let reentry =
            std::panic::catch_unwind(|| FileReadSourceTurn::run(|| FileReadSourceTurn::run(|| ())));
        assert!(reentry.is_err());

        let context = ToolUseContext::default();
        context
            .dynamic_skill_dir_triggers
            .as_ref()
            .unwrap()
            .add("after-reentry".to_string());
        assert!(
            context
                .dynamic_skill_dir_triggers
                .as_ref()
                .unwrap()
                .contains("after-reentry")
        );
    }

    #[test]
    fn trigger_iteration_and_snapshot_clear_match_official_race_boundaries() {
        let nested = SharedOrderedTriggerSet::fresh();
        nested.add("first".to_string());
        assert_eq!(nested.next_or_clear(0).as_deref(), Some("first"));
        nested.add("joined-before-terminal".to_string());
        assert_eq!(
            nested.next_or_clear(1).as_deref(),
            Some("joined-before-terminal")
        );
        assert_eq!(nested.next_or_clear(2), None);
        assert!(nested.is_empty());
        nested.add("after-terminal".to_string());
        assert_eq!(nested.next_or_clear(0).as_deref(), Some("after-terminal"));

        let dynamic = SharedOrderedTriggerSet::fresh();
        dynamic.add("snapshotted".to_string());
        let snapshot = dynamic.snapshot();
        dynamic.add("added-during-io".to_string());
        assert_eq!(snapshot, vec!["snapshotted"]);
        dynamic.clear();
        assert!(dynamic.is_empty());
    }

    #[test]
    fn file_read_optional_trigger_absence_survives_clone_and_detach() {
        let mut context = ToolUseContext::default();
        context.nested_memory_attachment_triggers = None;
        context.dynamic_skill_dir_triggers = None;
        assert!(context.clone().nested_memory_attachment_triggers.is_none());
        assert!(context.clone().dynamic_skill_dir_triggers.is_none());
    }

    #[test]
    fn tool_use_context_get_set_app_state_reaches_live_store() {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.verbose = false;
        let store = crate::state::store::AppStore::new(initial, None);
        let context = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_app_store(store.clone());

        assert!(!context.get_app_state().verbose);
        context.set_app_state(|state| {
            state.verbose = true;
        });
        assert_eq!(store.get().verbose, true);
        assert!(context.get_app_state().verbose);

        context.set_app_state_for_tasks(|state| {
            state.foregrounded_task_id = Some("task-1".into());
        });
        assert_eq!(store.get().foregrounded_task_id.as_deref(), Some("task-1"));
    }

    #[test]
    fn tool_use_context_set_app_state_respects_writable_flag() {
        // CC `forkedAgent.ts:410-417`: an async subagent's `setAppState` is a
        // no-op while its `setAppStateForTasks` still reaches the root.
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.verbose = false;
        let store = crate::state::store::AppStore::new(initial, None);
        let parent = ToolUseContext::with_permission_context(ToolPermissionContext::default())
            .with_app_store(store.clone());
        let context = crate::utils::forked_agent::create_subagent_context(
            &parent,
            crate::utils::forked_agent::SubagentContextOverrides::default(),
        );
        assert!(!context.app_store.writable);
        context.set_app_state(|state| {
            state.verbose = true;
        });
        assert!(!store.get().verbose);
        context.set_app_state_for_tasks(|state| {
            state.verbose = true;
        });
        assert!(store.get().verbose);
    }

    /// A `setAppState` handed on as a value (`spawnMultiAgent.ts:899`,
    /// `inProcessRunner.ts:902`) writes the root only inside the fence; an
    /// async subagent's is CC's no-op.
    #[test]
    fn store_for_set_app_state_reaches_the_root_only_inside_the_writable_fence() {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let parent = ToolUseContext::default().with_app_store(store.clone());
        parent
            .app_store
            .store_for_set_app_state()
            .replace_with(|state| state.verbose = true);
        assert!(store.get().verbose);

        let child = crate::utils::forked_agent::create_subagent_context(
            &parent,
            crate::utils::forked_agent::SubagentContextOverrides::default(),
        );
        assert!(!child.app_store.writable);
        child
            .app_store
            .store_for_set_app_state()
            .replace_with(|state| state.verbose = false);
        assert!(store.get().verbose);
    }

    #[test]
    fn interruptible_tool_state_matches_all_executing_tools_rule() {
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = observed.clone();
        let mut context = ToolUseContext::default();
        context.set_has_interruptible_tool_in_progress =
            SetHasInterruptibleToolInProgress(Some(std::sync::Arc::new(move |value| {
                sink.lock().unwrap().push(value);
            })));

        context.mark_in_progress_with_behavior("cancel", InterruptBehavior::Cancel);
        assert_eq!(observed.lock().unwrap().last().copied(), Some(true));
        context.mark_in_progress_with_behavior("block", InterruptBehavior::Block);
        assert_eq!(observed.lock().unwrap().last().copied(), Some(false));
        context.mark_complete("block");
        assert_eq!(observed.lock().unwrap().last().copied(), Some(true));
        context.mark_complete("cancel");
        assert_eq!(observed.lock().unwrap().last().copied(), Some(false));
    }

    fn session_allow_rule(tool_name: &str) -> crate::types::permissions::PermissionUpdate {
        crate::types::permissions::PermissionUpdate::AddRules {
            destination: crate::types::permissions::PermissionUpdateDestination::Session,
            behavior: crate::types::permissions::PermissionBehavior::Allow,
            rules: vec![crate::types::permissions::PermissionRuleValue::new(
                tool_name, None,
            )],
        }
    }

    fn session_allow_rules(
        context: &ToolPermissionContext,
    ) -> Vec<crate::types::permissions::PermissionRuleValue> {
        context
            .always_allow_rules
            .get(&crate::types::permissions::PermissionRuleSource::Session)
            .cloned()
            .unwrap_or_default()
    }

    /// The live-context half of `persistPermissions` with a setter that
    /// writes the context's own store.
    fn apply_permission_updates(
        context: &ToolUseContext,
        updates: &[crate::types::permissions::PermissionUpdate],
    ) {
        let store = &context.app_store.store;
        crate::hooks::tool_permission::permission_context::apply_permission_updates_to_live_context(
            store,
            |next| store.replace_with(|state| state.set_tool_permission_context(next)),
            updates,
        );
    }

    /// CC `PermissionContext.ts:142-145`, run where another thread can write
    /// the same context: the updates land on what the store holds when they
    /// are applied, and the context reads the result back.
    #[test]
    fn apply_permission_updates_lands_on_the_stores_current_value() {
        use crate::types::permissions::PermissionMode;

        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let context = ToolUseContext::default().with_app_store(store.clone());
        // Someone else changes the mode after this context was built.
        store.replace_with(|state| {
            let mut permission = (*state.tool_permission_context).clone();
            permission.mode = PermissionMode::AcceptEdits;
            state.set_tool_permission_context(permission);
        });

        apply_permission_updates(&context, &[session_allow_rule("Bash")]);

        let stored = (*store.get().tool_permission_context).clone();
        assert_eq!(stored.mode, PermissionMode::AcceptEdits);
        assert_eq!(
            session_allow_rules(&stored),
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash", None
            )]
        );
        assert_eq!(*context.get_app_state().tool_permission_context, stored);

        // No updates is no write (`PermissionContext.ts:140`).
        let revision = store.revision();
        apply_permission_updates(&context, &[]);
        assert_eq!(store.revision(), revision);
    }

    /// CC's `ToolUseContext` always has a `getAppState` (`Tool.ts:182`). A
    /// context nobody attached to a session's store has a store of its own:
    /// what it was built with is its state, writes land there, and a clone of
    /// the context — CC's `{ ...toolUseContext }` — shares it.
    #[test]
    fn a_context_nobody_attached_to_a_session_owns_its_state() {
        use crate::types::permissions::PermissionMode;

        let context = ToolUseContext::with_permission_context(ToolPermissionContext {
            mode: PermissionMode::Plan,
            ..Default::default()
        });
        assert_eq!(
            context.get_app_state().tool_permission_context.mode,
            PermissionMode::Plan
        );

        let copy = context.clone();
        apply_permission_updates(&copy, &[session_allow_rule("Bash")]);

        assert_eq!(
            session_allow_rules(&context.get_app_state().tool_permission_context),
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash", None
            )]
        );
        // Another context's state is another store.
        assert!(
            session_allow_rules(
                &ToolUseContext::default()
                    .get_app_state()
                    .tool_permission_context
            )
            .is_empty()
        );
    }

    /// CC `SkillTool.ts:779-799`, `:824-836`: each wrapper calls the
    /// `getAppState` it replaced, so wrappers chain, every read is computed
    /// from what the store holds at that moment, and nothing reaches the
    /// store.
    #[test]
    fn wrap_get_app_state_projects_every_read_and_chains() {
        use crate::types::permissions::{
            PermissionMode, PermissionRuleSource, PermissionRuleValue,
        };

        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let mut context = ToolUseContext::default().with_app_store(store.clone());
        context.wrap_get_app_state(|state| {
            let mut permission = (*state.tool_permission_context).clone();
            permission
                .always_allow_rules
                .entry(PermissionRuleSource::Command)
                .or_default()
                .push(PermissionRuleValue::new("Write", None));
            state.tool_permission_context = std::sync::Arc::new(permission);
        });
        context.wrap_get_app_state(|state| {
            state.effort_value = Some(crate::utils::effort::EffortValue::Named("low".into()));
        });

        let command_rules = |state: &crate::state::app_state_store::AppState| {
            state
                .tool_permission_context
                .always_allow_rules
                .get(&PermissionRuleSource::Command)
                .cloned()
                .unwrap_or_default()
        };
        let read = context.get_app_state();
        assert_eq!(
            command_rules(&read),
            vec![PermissionRuleValue::new("Write", None)]
        );
        assert_eq!(
            read.effort_value,
            Some(crate::utils::effort::EffortValue::Named("low".into()))
        );
        assert_eq!(read.tool_permission_context.mode, PermissionMode::Default);

        // The store is untouched, and a later store write shows through.
        let stored = store.get();
        assert!(command_rules(&stored).is_empty());
        assert_eq!(stored.effort_value, None);
        store.replace_with(|state| {
            let mut permission = (*state.tool_permission_context).clone();
            permission.mode = PermissionMode::Plan;
            state.set_tool_permission_context(permission);
        });
        let read = context.get_app_state();
        assert_eq!(read.tool_permission_context.mode, PermissionMode::Plan);
        assert_eq!(
            command_rules(&read),
            vec![PermissionRuleValue::new("Write", None)]
        );
    }
}
