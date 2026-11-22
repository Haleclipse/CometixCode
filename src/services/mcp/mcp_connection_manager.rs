//! MCP connection manager: the mounted component plus its context boundary.
//! Maps to: CC `services/mcp/MCPConnectionManager.tsx`.
//!
//! CC mounts `<MCPConnectionManager …>` inside `screens/REPL.tsx:6134-6138`,
//! and the connection work is an effect inside `useManageMCPConnections`
//! (`:770-838`). That placement is what orders it: the effect cannot run before
//! the component mounts, which cannot happen before `AppStateProvider` has
//! created the store and bound its change pipeline.
//!
//! Cometix used to spawn the same work from `main.rs` ahead of `render_loop()`,
//! onto a multi-threaded runtime, with nothing ordering it against
//! `bind_on_change`. An MCP write could therefore land before adoption and be
//! silent where CC's would notify. These are mounted-effect writes at the
//! source, not pre-mount writes, so the fix is to put them where the source
//! puts them rather than to add a barrier CC has no counterpart for
//! (P5 G10).

use iocraft::prelude::*;
use std::sync::Arc;

use crate::services::mcp::types::McpServerConnection;
use crate::state::store::AppStore;

/// Maps to: CC `MCPConnectionManagerProps` (`:47-51`) — `dynamicMcpConfig` and
/// `isStrictMcpConfig` are props at the source too, carried here inside
/// `McpStartupConfig`.
#[derive(Default, Props)]
pub struct McpConnectionManagerProps<'a> {
    /// Maps to: CC `MCPConnectionManagerProps.children` (`:48`).
    pub children: Vec<AnyElement<'a>>,
    /// The adopted store. `Option` only because iocraft `Props` must derive
    /// `Default`; a missing store makes the effect a no-op rather than a panic,
    /// since this component renders nothing a caller could be waiting on.
    pub app_store: Option<AppStore>,
    pub mcp_startup: Option<Arc<crate::main::McpStartupConfig>>,
}

/// Maps to: CC `MCPConnectionManager` (`:55-73`).
///
/// Owns the connection effect AND publishes the context its two hooks read,
/// wrapping its children exactly as `<MCPConnectionContext.Provider>` does
/// (`:69-73`).
///
/// Until 2026-08-04 this component existed but was never mounted: the effect
/// was called straight from `screens/repl.rs`, and the REPL comment claimed a
/// mapping to `REPL.tsx:6134-6138` that the code did not implement. With no
/// manager in the tree there was no context to read, which is precisely why
/// consumers had invented `use_mcp` — a store-derived writer with no CC
/// counterpart. Mounting it is what makes the source's hooks possible.
/// A raw `Component`, not a `#[component]` function, for the same reason
/// iocraft's own `ContextProvider` is: a pass-through parent must hand its
/// children to `update_children` by `iter_mut()`. A `#[component]` fn can only
/// move them into the element it returns, i.e. `drain()` — which empties the
/// props on the first render and leaves every later frame blank.
#[derive(Default)]
pub struct McpConnectionManager;

/// How many times a manager has been mounted in this process — the REPL
/// tests assert a dialog coming and going does not remount it.
#[cfg(test)]
pub(crate) static MOUNTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Component for McpConnectionManager {
    type Props<'a> = McpConnectionManagerProps<'a>;

    fn new(_props: &Self::Props<'_>) -> Self {
        #[cfg(test)]
        MOUNTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }

    fn update(
        &mut self,
        props: &mut Self::Props<'_>,
        mut hooks: Hooks,
        updater: &mut ComponentUpdater,
    ) {
        let mut hooks = hooks.with_context_stack(updater.component_context_stack());
        // CC `:60-63` — the connection work, returning the two callbacks.
        let manage = super::use_manage_mcp_connections::use_manage_mcp_connections(
            &mut hooks,
            props.app_store.clone(),
            props.mcp_startup.as_ref().map(Arc::clone),
        );
        // CC `:64-67` — `useMemo(() => ({reconnectMcpServer, toggleMcpServer}), …)`.
        // The callbacks hold the hook's queue, which keeps its identity for
        // as long as the store does, so the published value is as stable as
        // CC's memo.
        let context = McpConnectionContext { manage };

        // CC `:69-73`. Published UNCONDITIONALLY, as at the source: being
        // inside the manager is the whole precondition its two hooks check.
        // Without a store (the `Props: Default` artifact) the callbacks find
        // no server and throw as CC's would on an empty client list, which is
        // a different thing from "the manager is not mounted" and must not be
        // reported as one.
        updater.set_transparent_layout(true);
        updater.update_children(
            props.children.iter_mut(),
            Some(Context::owned(context).borrow()),
        );
    }
}

/// Maps to: CC `MCPConnectionContextValue` (`:15-24`) — the memoized
/// `{ reconnectMcpServer, toggleMcpServer }` pair the manager publishes.
#[derive(Clone)]
pub struct McpConnectionContext {
    /// What the manager's `useManageMCPConnections` returned (`:60-63`).
    manage: crate::services::mcp::use_manage_mcp_connections::ManageMcpConnections,
}

/// Maps to: CC `useMcpReconnect()` context error string.
pub const USE_MCP_RECONNECT_CONTEXT_ERROR: &str =
    "useMcpReconnect must be used within MCPConnectionManager";
/// Maps to: CC `useMcpToggleEnabled()` context error string.
pub const USE_MCP_TOGGLE_ENABLED_CONTEXT_ERROR: &str =
    "useMcpToggleEnabled must be used within MCPConnectionManager";

/// The single function CC's `useMcpReconnect()` returns (`:36`).
///
/// A newtype rather than a bare closure because the callback is `async`; Rust
/// has no ergonomic first-class async closure, and returning the whole context
/// would hand a reconnect-only consumer the toggle callback the source withheld.
#[derive(Clone)]
pub struct ReconnectMcpServer(McpConnectionContext);

impl ReconnectMcpServer {
    /// Maps to: CC `reconnectMcpServer(serverName)`; `None` is its
    /// not-found throw.
    pub async fn call(&self, server_name: &str) -> Option<McpServerConnection> {
        self.0.manage.reconnect_mcp_server(server_name).await
    }
}

/// The single function CC's `useMcpToggleEnabled()` returns (`:45`).
#[derive(Clone)]
pub struct ToggleMcpServer(McpConnectionContext);

impl ToggleMcpServer {
    /// Maps to: CC `toggleMcpServer(serverName)` — `Err` is the source's throw.
    pub async fn call(&self, server_name: &str) -> anyhow::Result<()> {
        self.0.manage.toggle_mcp_server(server_name).await
    }
}

/// Maps to: CC `useMcpReconnect()` (`:30-37`) — throws outside the manager.
pub fn use_mcp_reconnect(hooks: &mut Hooks) -> ReconnectMcpServer {
    ReconnectMcpServer(
        hooks
            .try_use_context::<McpConnectionContext>()
            .expect(USE_MCP_RECONNECT_CONTEXT_ERROR)
            .clone(),
    )
}

/// Maps to: CC `useMcpToggleEnabled()` (`:39-46`) — throws outside the manager.
pub fn use_mcp_toggle_enabled(hooks: &mut Hooks) -> ToggleMcpServer {
    ToggleMcpServer(
        hooks
            .try_use_context::<McpConnectionContext>()
            .expect(USE_MCP_TOGGLE_ENABLED_CONTEXT_ERROR)
            .clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_connection_manager_context_errors_match_official_copy() {
        assert_eq!(
            USE_MCP_RECONNECT_CONTEXT_ERROR,
            "useMcpReconnect must be used within MCPConnectionManager"
        );
        assert_eq!(
            USE_MCP_TOGGLE_ENABLED_CONTEXT_ERROR,
            "useMcpToggleEnabled must be used within MCPConnectionManager"
        );
    }

    /// CC `reconnectMcpServer` hands its result to `onConnectionAttempt`
    /// (`useManageMCPConnections.ts:1062-1064`), which assigns the
    /// connected client's `onclose` (`:333`) and queues the result; it writes
    /// no pending record first (`:1046-1071`).
    #[test]
    fn a_manual_reconnect_assigns_the_connections_onclose() {
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let fixture = crate::services::mcp::client::counting_fixture::CountingFixture::new();
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                const SERVER: &str = "manager-reconnect-stdio-fixture";
                let store = crate::state::store::AppStore::new(
                    crate::state::app_state_store::AppState::default(),
                    None,
                );
                store.replace_with(|app| {
                    let mut mcp = (*app.mcp).clone();
                    mcp.clients.push(
                        crate::services::mcp::client::McpConnectionDiscovery::failed(
                            SERVER,
                            &fixture.config(&[]),
                            "closed",
                        )
                        .server,
                    );
                    app.mcp = Arc::new(mcp);
                });
                // Every record type the store publishes from here on.
                let (published, seen) = async_channel::unbounded();
                let observer = store.clone();
                let _listener = store.subscribe(Arc::new(move || {
                    let _ = published.try_send(observer.get().mcp.clients[0].connection_type());
                }));

                let manage =
                    crate::services::mcp::use_manage_mcp_connections::ManageMcpConnections::for_store(
                        store,
                    );
                let server = manage
                    .reconnect_mcp_server(SERVER)
                    .await
                    .expect("the server is in the state");
                let client = &server.as_connected().expect("connected").client;
                assert!(client.onclose().is_some());
                eprintln!("MCP reconnect: waiting for the result's flush");
                let first = seen.recv().await.expect("the store subscription ended");
                assert_eq!(
                    first,
                    crate::services::mcp::types::McpServerConnectionType::Connected,
                    "the reconnect's first write is its result, not a pending record"
                );

                crate::services::mcp::client::clear_server_cache(SERVER, None).await;
            });
    }

    #[derive(Default, Props)]
    struct TogglerProps {
        result: Arc<std::sync::Mutex<Option<Result<(), String>>>>,
    }

    /// Disables "docs" once, through the context the manager publishes.
    #[component]
    fn Toggler(props: &TogglerProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use futures::FutureExt as _;
        let toggle = use_mcp_toggle_enabled(&mut hooks);
        let mut result = props.result.lock().unwrap();
        if result.is_none() {
            *result = Some(
                toggle
                    .call("docs")
                    .now_or_never()
                    .expect("a failed server's disable does not await")
                    .map_err(|error| error.to_string()),
            );
        }
        element!(View)
    }

    /// CC `MCPConnectionManager.tsx:60-73`: the manager publishes what its `useManageMCPConnections`
    /// returned, so a toggle writes through the hook's own queue. With the
    /// store turn held the timer's flush cannot land; the record reaches the
    /// store only through the hook's unmount flush (`:1035-1039`), which
    /// flushes that queue alone.
    #[test]
    fn the_manager_publishes_the_hooks_queue() {
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.mcp = Arc::new(crate::state::app_state_store::McpState {
            clients: vec![McpServerConnection::failed(
                "docs",
                crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs"),
                None,
            )],
            ..Default::default()
        });
        let store = AppStore::new(initial, None);
        let result = Arc::new(std::sync::Mutex::new(None));
        let turn = crate::state::store::enter_store_turn_segment();
        // Mounts, toggles and unmounts.
        let _ = element! {
            McpConnectionManager(app_store: Some(store.clone())) {
                Toggler(result: result.clone())
            }
        }
        .to_string();
        assert_eq!(result.lock().unwrap().clone(), Some(Ok(())));
        assert_eq!(
            store.get().mcp.clients[0].connection_type(),
            crate::services::mcp::types::McpServerConnectionType::Disabled,
            "the toggle's record was not in the queue the hook's unmount flushed"
        );
        drop(turn);
    }
}
