//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/mcpSocketClient.ts`.
//!
//! The MCP server's connection to one native host socket (a named pipe on
//! Windows), framed as the host frames it: a 4-byte little-endian length,
//! then that many bytes of JSON.
//!
//! Runtime mapping: CC's socket listeners and timers become tasks on the
//! process runtime, started in the caller's stores (PORTING.md A5), each
//! sharing the client's state ([`Inner`]). A socket's events are its
//! connection task's, handled in the order they come; taking the socket out
//! of the state is `removeAllListeners()`, so a closed socket's late events
//! are dropped, as CC's are. A timer checks, once it is due, that it has not
//! been cleared. A connect attempt runs to its end even if its caller stops
//! waiting, as CC's promise does. Without a process runtime (an embedding
//! that published none) no socket or timer starts, and the attempt is
//! logged and given up.
//!
//! CC's timing is kept as it is:
//! - a connect attempt's 5-second timeout is cleared only by that socket's
//!   own events, so after the socket is closed it can still fire and close
//!   whichever socket is current;
//! - one request is in flight at a time: a second replaces the first's
//!   callback, which then waits out its own timeout, and a timeout clears
//!   the callback whoever set it;
//! - the receive buffer outlives a closed socket until `disconnect`;
//! - after `close` the dead socket stays current until the next connect, so
//!   `ensureConnected` waits on a reconnect rather than starting one.
//!
//! On Windows a busy pipe (every instance taken) is tried again until the
//! connect timeout, where libuv waits for an instance (`WaitNamedPipe`).
//!
//! @cometix offset: the socket directory checked for owner-only permissions
//! is named `cometix-mcp-browser-bridge-` (`claude_in_chrome/common.rs`).

#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::utils::errors::js_error_string;
use crate::utils::slow_operations::{json_parse, json_stringify};

use super::types::{
    ClaudeForChromeContext, Notification, NotificationHandler, PermissionMode, PermissionOverrides,
    SocketClient,
};

/// Maps to: CC `mcpSocketClient.ts:13-18` `SocketConnectionError`.
#[derive(Debug)]
pub struct SocketConnectionError {
    pub message: String,
}

impl SocketConnectionError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SocketConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SocketConnectionError {}

/// CC's `setTimeout`/`void` on its one event loop: a task on the process
/// runtime in the caller's stores, `None` without one.
fn spawn_on_process_runtime(
    work: impl std::future::Future<Output = ()> + Send + 'static,
) -> Option<JoinHandle<()>> {
    let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work()?;
    Some(runtime.spawn(crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(work)))
}

/// Node's `error.code` for a socket error: the socket errnos CC's `error`
/// listener names, which the file-error projection
/// (`errors::io_errno_code`, whose codes pick Node's file error texts) does
/// not, then that projection.
fn socket_error_code(error: &std::io::Error) -> Option<&'static str> {
    #[cfg(unix)]
    {
        let code = match error.raw_os_error() {
            Some(libc::ECONNREFUSED) => Some("ECONNREFUSED"),
            Some(libc::ECONNRESET) => Some("ECONNRESET"),
            Some(libc::ECONNABORTED) => Some("ECONNABORTED"),
            Some(libc::EOPNOTSUPP) => Some("EOPNOTSUPP"),
            Some(libc::EPIPE) => Some("EPIPE"),
            Some(libc::ENOENT) => Some("ENOENT"),
            _ => None,
        };
        if code.is_some() {
            return code;
        }
    }
    crate::utils::errors::io_errno_code(error)
}

/// A timer `clearTimeout` can clear: its task, and the id it checks once it
/// is due, as a task that has finished sleeping may already be running.
struct Timer {
    id: u64,
    task: Option<JoinHandle<()>>,
}

/// The socket `this.socket` holds.
struct Socket {
    /// Which socket this is, so a closed socket's events are ignored.
    id: u64,
    /// `socket.write`: frames for the connection task, in order.
    writes: mpsc::UnboundedSender<Vec<u8>>,
    /// The connection: connect, then read and write until it ends.
    task: Option<JoinHandle<()>>,
    /// The connect attempt's timeout, until the socket's events clear it.
    connect_timeout: Option<Timer>,
}

/// The class's fields.
struct State {
    socket: Option<Socket>,
    next_socket_id: u64,
    connected: bool,
    connecting: bool,
    response_callback: Option<oneshot::Sender<Value>>,
    notification_handler: Option<NotificationHandler>,
    response_buffer: Vec<u8>,
    reconnect_attempts: u32,
    reconnect_timer: Option<Timer>,
    next_timer_id: u64,
    /// The connect timeouts not yet cleared or fired, whichever socket set
    /// them.
    pending_connect_timeouts: Vec<u64>,
}

/// What the client's socket and timer tasks share with it: the context and
/// the class's fields.
struct Inner {
    context: ClaudeForChromeContext,
    /// Maps to: CC `mcpSocketClient.ts:62-64` `disableAutoReconnect`: when
    /// true, disables automatic reconnection. Used by McpSocketPool which
    /// manages reconnection externally by rescanning available sockets.
    disable_auto_reconnect: AtomicBool,
    state: Mutex<State>,
}

/// Maps to: CC `mcpSocketClient.ts:49-485` `McpSocketClient`.
pub struct McpSocketClient {
    inner: Arc<Inner>,
}

/// Maps to: CC `mcpSocketClient.ts:58` `maxReconnectAttempts`.
const MAX_RECONNECT_ATTEMPTS: u32 = 10;
/// Maps to: CC `mcpSocketClient.ts:59` `reconnectDelay`.
const RECONNECT_DELAY_MS: f64 = 1000.0;

impl McpSocketClient {
    fn new(context: ClaudeForChromeContext) -> Self {
        Self {
            inner: Arc::new(Inner {
                context,
                disable_auto_reconnect: AtomicBool::new(false),
                state: Mutex::new(State {
                    socket: None,
                    next_socket_id: 0,
                    connected: false,
                    connecting: false,
                    response_callback: None,
                    notification_handler: None,
                    response_buffer: Vec::new(),
                    reconnect_attempts: 0,
                    reconnect_timer: None,
                    next_timer_id: 0,
                    pending_connect_timeouts: Vec::new(),
                }),
            }),
        }
    }

    /// CC `client.disableAutoReconnect = true` (`mcpSocketPool.ts:295`).
    pub fn set_disable_auto_reconnect(&self, disable: bool) {
        self.inner
            .disable_auto_reconnect
            .store(disable, Ordering::SeqCst);
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_timer_id(state: &mut State) -> u64 {
        state.next_timer_id += 1;
        state.next_timer_id
    }

    /// Maps to: CC `mcpSocketClient.ts:70-183` `connect`: unless already
    /// connecting, closes the current socket and opens another.
    async fn connect(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.connecting {
                drop(state);
                self.context.logger.info(&format!(
                    "[{}] Already connecting, skipping duplicate attempt",
                    self.context.server_name
                ));
                return;
            }

            Self::close_socket(&mut state);
            state.connecting = true;
        }
        self.open_socket_to_end().await;
    }

    /// The rest of `connect` once it is connecting, run to its end whoever
    /// still waits for it.
    async fn open_socket_to_end(self: &Arc<Self>) {
        let inner = Arc::clone(self);
        let _ = crate::utils::process_runtime::run_to_end(async move { inner.open_socket().await })
            .await;
    }

    /// `connect` from its path on (CC `:83-182`): checks the path's
    /// permissions, and opens a socket whose events drive the state from
    /// then on.
    async fn open_socket(self: &Arc<Self>) {
        let server_name = &self.context.server_name;
        let logger = &self.context.logger;

        let socket_path = match &self.context.get_socket_path {
            Some(get_socket_path) => get_socket_path(),
            None => self.context.socket_path.clone(),
        };
        logger.info(&format!(
            "[{server_name}] Attempting to connect to: {socket_path}"
        ));

        if let Err(error) = self.validate_socket_security(&socket_path).await {
            self.lock().connecting = false;
            logger.info(&format!(
                "[{server_name}] Security validation failed: {}",
                js_error_string(&error)
            ));
            // Don't retry on security failures (wrong perms/owner) - those won't
            // self-resolve. Only the error handler retries on transient errors.
            return;
        }

        // The state is held while both tasks start, so neither runs before
        // the socket holds them.
        let mut state = self.lock();
        state.next_socket_id += 1;
        let id = state.next_socket_id;
        let (writes, write_queue) = mpsc::unbounded_channel();

        let Some(task) =
            spawn_on_process_runtime(run_socket(Arc::clone(self), id, socket_path, write_queue))
        else {
            state.connecting = false;
            drop(state);
            logger.info(&format!("[{server_name}] No process runtime to connect on"));
            return;
        };

        // Timeout the initial connection attempt - if socket file exists but native
        // host is dead, the connect can hang indefinitely
        let timer_id = Self::next_timer_id(&mut state);
        state.pending_connect_timeouts.push(timer_id);
        let connect_timeout = spawn_on_process_runtime({
            let inner = Arc::clone(self);
            async move {
                tokio::time::sleep(Duration::from_millis(5000)).await;
                inner.on_connect_timeout(timer_id);
            }
        });
        state.socket = Some(Socket {
            id,
            writes,
            task: Some(task),
            connect_timeout: Some(Timer {
                id: timer_id,
                task: connect_timeout,
            }),
        });
    }

    /// The connect timeout's callback (CC `:101-109`), unless it was
    /// cleared.
    fn on_connect_timeout(self: &Arc<Self>, timer_id: u64) {
        let mut state = self.lock();
        let Some(pending) = state
            .pending_connect_timeouts
            .iter()
            .position(|id| *id == timer_id)
        else {
            return;
        };
        state.pending_connect_timeouts.remove(pending);
        if !state.connected {
            self.context.logger.info(&format!(
                "[{}] Connection attempt timed out after 5000ms",
                self.context.server_name
            ));
            Self::close_socket(&mut state);
            drop(state);
            self.schedule_reconnect();
        }
    }

    /// Whether the current socket is socket `id` (its listeners are still
    /// attached).
    fn is_current_socket(state: &State, id: u64) -> bool {
        state.socket.as_ref().is_some_and(|socket| socket.id == id)
    }

    /// `clearTimeout(connectTimeout)`, from socket `id`'s listeners.
    fn clear_connect_timeout(state: &mut State, id: u64) {
        let timer = state
            .socket
            .as_mut()
            .filter(|socket| socket.id == id)
            .and_then(|socket| socket.connect_timeout.take());
        if let Some(timer) = timer {
            if let Some(task) = timer.task {
                task.abort();
            }
            state
                .pending_connect_timeouts
                .retain(|pending| *pending != timer.id);
        }
    }

    /// The socket's `connect` listener (CC `:111-117`).
    fn on_connect(&self, id: u64) {
        let mut state = self.lock();
        if !Self::is_current_socket(&state, id) {
            return;
        }
        Self::clear_connect_timeout(&mut state, id);
        state.connected = true;
        state.connecting = false;
        state.reconnect_attempts = 0;
        drop(state);
        self.context.logger.info(&format!(
            "[{}] Successfully connected to bridge server",
            self.context.server_name
        ));
    }

    /// The socket's `data` listener (CC `:119-154`): each whole message in
    /// turn is a notification for the handler, the tool response for the
    /// waiting request, or logged.
    fn on_data(&self, id: u64, data: &[u8]) {
        let server_name = &self.context.server_name;
        let logger = &self.context.logger;
        {
            let mut state = self.lock();
            if !Self::is_current_socket(&state, id) {
                return;
            }
            state.response_buffer.extend_from_slice(data);
        }

        loop {
            let mut state = self.lock();
            let buffer = &state.response_buffer;
            if buffer.len() < 4 {
                return;
            }
            let length = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;

            if buffer.len() < 4 + length {
                return;
            }

            let message_bytes: Vec<u8> =
                state.response_buffer.drain(..4 + length).skip(4).collect();

            let message = match json_parse(&String::from_utf8_lossy(&message_bytes)) {
                Ok(message) => message.to_json(),
                Err(error) => {
                    drop(state);
                    logger.info(&format!(
                        "[{server_name}] Failed to parse message: SyntaxError: {error}"
                    ));
                    continue;
                }
            };
            // `"method" in message` throws for a primitive.
            let object = match &message {
                Value::Object(object) => Some(object),
                Value::Array(_) => None,
                _ => {
                    drop(state);
                    logger.info(&format!(
                        "[{server_name}] Failed to parse message: TypeError: Cannot use 'in' operator to search for 'method' in {}",
                        crate::utils::zod::js_string(&message)
                    ));
                    continue;
                }
            };

            if let Some(method) = object
                .and_then(|object| object.get("method"))
                .and_then(Value::as_str)
            {
                let notification = Notification {
                    method: method.to_owned(),
                    params: object.and_then(|object| object.get("params")).cloned(),
                };
                let handler = state.notification_handler.clone();
                drop(state);
                logger.info(&format!(
                    "[{server_name}] Received notification: {}",
                    notification.method
                ));
                if let Some(handler) = handler {
                    handler(notification);
                }
            } else if object
                .is_some_and(|object| object.contains_key("result") || object.contains_key("error"))
            {
                // handleResponse (CC `:235-241`)
                let callback = state.response_callback.take();
                drop(state);
                logger.info(&format!(
                    "[{server_name}] Received tool response: [object Object]"
                ));
                if let Some(callback) = callback {
                    let _ = callback.send(message);
                }
            } else {
                drop(state);
                logger.info(&format!(
                    "[{server_name}] Received unknown message: {}",
                    crate::utils::zod::js_string(&message)
                ));
            }
        }
    }

    /// The socket's `error` listener (CC `:156-175`): a transient error
    /// schedules a reconnect.
    fn on_error(self: &Arc<Self>, id: u64, error: &std::io::Error) {
        let code = socket_error_code(error);
        {
            let mut state = self.lock();
            if !Self::is_current_socket(&state, id) {
                return;
            }
            Self::clear_connect_timeout(&mut state, id);
            state.connected = false;
            state.connecting = false;
        }
        self.context.logger.info(&format!(
            "[{}] Socket error (code: {}): Error: {error}",
            self.context.server_name,
            code.unwrap_or("undefined")
        ));

        if code.is_some_and(|code| {
            [
                "ECONNREFUSED", // Native host not listening (stale socket)
                "ECONNRESET",   // Connection reset by peer
                "EPIPE",        // Broken pipe (native host died mid-write)
                "ENOENT",       // Socket file was deleted
                "EOPNOTSUPP",   // Socket file exists but is not a valid socket
                "ECONNABORTED", // Connection aborted
            ]
            .contains(&code)
        }) {
            self.schedule_reconnect();
        }
    }

    /// The socket's `close` listener (CC `:177-182`).
    fn on_close(self: &Arc<Self>, id: u64) {
        {
            let mut state = self.lock();
            if !Self::is_current_socket(&state, id) {
                return;
            }
            Self::clear_connect_timeout(&mut state, id);
            state.connected = false;
            state.connecting = false;
        }
        self.schedule_reconnect();
    }

    /// Maps to: CC `mcpSocketClient.ts:185-233` `scheduleReconnect`: backs
    /// off from 1s by 1.5x up to 30s, and gives up after 100 attempts until
    /// the next tool call.
    fn schedule_reconnect(self: &Arc<Self>) {
        let server_name = &self.context.server_name;
        let logger = &self.context.logger;

        if self.disable_auto_reconnect.load(Ordering::SeqCst) {
            return;
        }

        let mut state = self.lock();
        if state.reconnect_timer.is_some() {
            drop(state);
            logger.info(&format!(
                "[{server_name}] Reconnect already scheduled, skipping"
            ));
            return;
        }

        state.reconnect_attempts += 1;
        let attempts = state.reconnect_attempts;

        // Give up after extended polling (~50 min). A new ensureConnected() call
        // from a tool request will restart the cycle if needed.
        let max_total_attempts = 100;
        if attempts > max_total_attempts {
            state.reconnect_attempts = 0;
            drop(state);
            logger.info(&format!(
                "[{server_name}] Giving up after {max_total_attempts} attempts. Will retry on next tool call."
            ));
            return;
        }

        // Use aggressive backoff for first 10 attempts, then slow poll every 30s.
        let delay = (RECONNECT_DELAY_MS * 1.5f64.powi(attempts as i32 - 1)).min(30000.0);

        let timer_id = Self::next_timer_id(&mut state);
        let task = spawn_on_process_runtime({
            let inner = Arc::clone(self);
            async move {
                tokio::time::sleep(Duration::from_millis(delay as u64)).await;
                {
                    let mut state = inner.lock();
                    if state.reconnect_timer.as_ref().map(|timer| timer.id) != Some(timer_id) {
                        return;
                    }
                    state.reconnect_timer = None;
                }
                inner.connect().await;
            }
        });
        if task.is_some() {
            state.reconnect_timer = Some(Timer { id: timer_id, task });
        }
        drop(state);

        if attempts <= MAX_RECONNECT_ATTEMPTS {
            logger.info(&format!(
                "[{server_name}] Reconnecting in {}ms (attempt {attempts})",
                delay.round()
            ));
        } else if attempts % 10 == 0 {
            // Log every 10th slow-poll attempt to avoid log spam
            logger.info(&format!(
                "[{server_name}] Still polling for native host (attempt {attempts})"
            ));
        }
    }

    /// Maps to: CC `mcpSocketClient.ts:249-285` `ensureConnected`: true once
    /// connected, connecting first when there is no socket; rejects after 5s
    /// of checking every 500ms. The check and `connect`'s claim on
    /// `connecting` are one step, as they are in CC's single thread.
    async fn ensure_connected(self: &Arc<Self>) -> anyhow::Result<bool> {
        let server_name = &self.context.server_name;

        let claimed = {
            let mut state = self.lock();
            if state.connected && state.socket.is_some() {
                return Ok(true);
            }
            let claimed = state.socket.is_none() && !state.connecting;
            if claimed {
                Self::close_socket(&mut state);
                state.connecting = true;
            }
            claimed
        };
        if claimed {
            self.open_socket_to_end().await;
        }

        // Wait for connection with timeout
        let connected = tokio::time::timeout(Duration::from_millis(5000), async {
            loop {
                if self.lock().connected {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await;
        match connected {
            Ok(()) => Ok(true),
            Err(_) => Err(SocketConnectionError::new(format!(
                "[{server_name}] Connection attempt timed out after 5000ms"
            ))
            .into()),
        }
    }

    /// Maps to: CC `mcpSocketClient.ts:287-325` `sendRequest`: writes the
    /// request and waits up to `timeout_ms` for the next tool response.
    async fn send_request(&self, request: &Value, timeout_ms: u64) -> anyhow::Result<Value> {
        let server_name = &self.context.server_name;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);

        let response = {
            let mut state = self.lock();
            let Some(socket) = state.socket.as_ref() else {
                return Err(SocketConnectionError::new(format!(
                    "[{server_name}] Cannot send request: not connected"
                ))
                .into());
            };
            let writes = socket.writes.clone();

            let (callback, response) = oneshot::channel();
            state.response_callback = Some(callback);

            let request_bytes = json_stringify(request, 0).into_bytes();
            let mut message = (request_bytes.len() as u32).to_le_bytes().to_vec();
            message.extend_from_slice(&request_bytes);
            // A closed socket drops the write, as Node's destroyed socket does.
            let _ = writes.send(message);
            response
        };

        match tokio::time::timeout_at(deadline, response).await {
            Ok(Ok(response)) => return Ok(response),
            // A later request took the callback: this one waits out its timer.
            Ok(Err(_)) => tokio::time::sleep_until(deadline).await,
            Err(_) => {}
        }
        self.lock().response_callback = None;
        Err(SocketConnectionError::new(format!(
            "[{server_name}] Tool request timed out after {timeout_ms}ms"
        ))
        .into())
    }

    /// Maps to: CC `mcpSocketClient.ts:351-370` `sendRequestWithRetry`: on a
    /// connection error or timeout, the native host may be a zombie
    /// (connected to dead Chrome), so reconnect to a fresh one and retry
    /// once.
    async fn send_request_with_retry(self: &Arc<Self>, request: &Value) -> anyhow::Result<Value> {
        let server_name = &self.context.server_name;

        match self.send_request(request, 30000).await {
            Ok(response) => Ok(response),
            Err(error) => {
                let Some(connection_error) = error.downcast_ref::<SocketConnectionError>() else {
                    return Err(error);
                };

                self.context.logger.info(&format!(
                    "[{server_name}] Connection error, forcing reconnect and retrying: {connection_error}"
                ));

                Self::close_socket(&mut self.lock());
                self.ensure_connected().await?;

                self.send_request(request, 30000).await
            }
        }
    }

    /// Maps to: CC `mcpSocketClient.ts:383-392` `closeSocket`.
    fn close_socket(state: &mut State) {
        if let Some(socket) = state.socket.take() {
            if let Some(task) = socket.task {
                task.abort();
            }
        }
        state.connected = false;
        state.connecting = false;
    }

    /// Maps to: CC `mcpSocketClient.ts:394-404` `cleanup`.
    fn cleanup(&self) {
        let mut state = self.lock();
        if let Some(Timer {
            task: Some(task), ..
        }) = state.reconnect_timer.take()
        {
            task.abort();
        }

        Self::close_socket(&mut state);
        state.reconnect_attempts = 0;
        state.response_buffer.clear();
        state.response_callback = None;
    }

    /// Maps to: CC `mcpSocketClient.ts:410-484` `validateSocketSecurity`: on
    /// Unix, the socket directory (when the path is in one) and the socket
    /// must be owner-only and the user's own; a missing socket passes.
    async fn validate_socket_security(&self, socket_path: &str) -> anyhow::Result<()> {
        #[cfg(not(unix))]
        {
            let _ = socket_path;
            Ok(())
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};

            let server_name = &self.context.server_name;
            let is_enoent = |error: &std::io::Error| socket_error_code(error) == Some("ENOENT");
            // SAFETY: `getuid` takes no arguments and cannot fail.
            let current_uid = unsafe { libc::getuid() };

            // Validate the parent directory permissions if it's the socket directory
            // (not /tmp itself, which has mode 1777 for legacy single-socket paths)
            let dir_path = crate::utils::fs_operations::native::dirname(Path::new(socket_path));
            let dir_path_text = dir_path.to_string_lossy().into_owned();
            let dir_basename = dir_path_text.split('/').next_back().unwrap_or_default();
            let is_socket_dir = dir_basename.starts_with("cometix-mcp-browser-bridge-");
            if is_socket_dir {
                match tokio::fs::metadata(&dir_path).await {
                    Ok(dir_stats) => {
                        if dir_stats.is_dir() {
                            let dir_mode = dir_stats.mode() & 0o777;
                            if dir_mode != 0o700 {
                                anyhow::bail!(
                                    "[{server_name}] Insecure socket directory permissions: {dir_mode:o} (expected 0700). Directory may have been tampered with."
                                );
                            }
                            if dir_stats.uid() != current_uid {
                                anyhow::bail!(
                                    "Socket directory not owned by current user (uid: {current_uid}, dir uid: {}). Potential security risk.",
                                    dir_stats.uid()
                                );
                            }
                        }
                    }
                    // Directory doesn't exist yet - native host will create it
                    Err(error) if is_enoent(&error) => {}
                    Err(error) => {
                        return Err(crate::utils::fs_operations::native_fs_error(
                            error, "stat", &dir_path, None,
                        )
                        .into());
                    }
                }
            }

            let stats = match tokio::fs::metadata(socket_path).await {
                Ok(stats) => stats,
                // The catch's ENOENT: no other step rejects with it.
                Err(error) if is_enoent(&error) => {
                    self.context.logger.info(&format!(
                        "[{server_name}] Socket not found, will be created by server"
                    ));
                    return Ok(());
                }
                Err(error) => {
                    return Err(crate::utils::fs_operations::native_fs_error(
                        error,
                        "stat",
                        Path::new(socket_path),
                        None,
                    )
                    .into());
                }
            };

            if !stats.file_type().is_socket() {
                anyhow::bail!("[{server_name}] Path exists but it's not a socket: {socket_path}");
            }

            let mode = stats.mode() & 0o777;
            if mode != 0o600 {
                anyhow::bail!(
                    "[{server_name}] Insecure socket permissions: {mode:o} (expected 0600). Socket may have been tampered with."
                );
            }

            if stats.uid() != current_uid {
                anyhow::bail!(
                    "Socket not owned by current user (uid: {current_uid}, socket uid: {}). Potential security risk.",
                    stats.uid()
                );
            }

            self.context.logger.info(&format!(
                "[{server_name}] Socket security validation passed"
            ));
            Ok(())
        }
    }
}

/// `net.createConnection(socketPath)` and the events it emits: `connect`,
/// then `data` until the socket ends (`close`), or `error` and `close`.
/// Writes queued before the connection are written once it is made.
async fn run_socket(
    inner: Arc<Inner>,
    id: u64,
    socket_path: String,
    mut write_queue: mpsc::UnboundedReceiver<Vec<u8>>,
) {
    #[cfg(unix)]
    let connected = tokio::net::UnixStream::connect(&socket_path).await;
    #[cfg(windows)]
    let connected = loop {
        // `ERROR_PIPE_BUSY`: every instance is taken; another comes once
        // the host accepts.
        const ERROR_PIPE_BUSY: i32 = 231;
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&socket_path) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            connected => break connected,
        }
    };
    let stream = match connected {
        Ok(stream) => stream,
        Err(error) => {
            inner.on_error(id, &error);
            inner.on_close(id);
            return;
        }
    };
    inner.on_connect(id);

    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut chunk = vec![0; 64 * 1024];
    loop {
        tokio::select! {
            message = write_queue.recv() => {
                let Some(message) = message else {
                    return;
                };
                if let Err(error) = writer.write_all(&message).await {
                    inner.on_error(id, &error);
                    inner.on_close(id);
                    return;
                }
            }
            read = reader.read(&mut chunk) => match read {
                Ok(0) => {
                    inner.on_close(id);
                    return;
                }
                Ok(count) => inner.on_data(id, &chunk[..count]),
                Err(error) => {
                    inner.on_error(id, &error);
                    inner.on_close(id);
                    return;
                }
            },
        }
    }
}

impl SocketClient for McpSocketClient {
    /// Maps to: CC `mcpSocketClient.ts:249-285` `ensureConnected`.
    fn ensure_connected(&self) -> BoxFuture<'_, anyhow::Result<bool>> {
        Box::pin(self.inner.ensure_connected())
    }

    /// Maps to: CC `mcpSocketClient.ts:327-342` `callTool`: an
    /// `execute_tool` request for the tool, sent with one retry.
    fn call_tool(
        &self,
        name: String,
        args: Map<String, Value>,
        _permission_overrides: Option<PermissionOverrides>,
    ) -> BoxFuture<'_, anyhow::Result<Value>> {
        let request = json!({
            "method": "execute_tool",
            "params": {
                "client_id": self.inner.context.client_type_id,
                "tool": name,
                "args": args,
            },
        });
        Box::pin(async move { self.inner.send_request_with_retry(&request).await })
    }

    /// Maps to: CC `mcpSocketClient.ts:379-381` `isConnected`.
    fn is_connected(&self) -> bool {
        self.inner.lock().connected
    }

    /// Maps to: CC `mcpSocketClient.ts:406-408` `disconnect`.
    fn disconnect(&self) {
        self.inner.cleanup();
    }

    /// Maps to: CC `mcpSocketClient.ts:243-247` `setNotificationHandler`.
    fn set_notification_handler(&self, handler: NotificationHandler) {
        self.inner.lock().notification_handler = Some(handler);
    }

    /// Maps to: CC `mcpSocketClient.ts:372-377` `setPermissionMode`.
    fn set_permission_mode(
        &self,
        _mode: PermissionMode,
        _allowed_domains: Option<Value>,
    ) -> Option<BoxFuture<'_, ()>> {
        // No-op: permission mode is only supported over the bridge (WebSocket) transport
        Some(Box::pin(async {}))
    }
}

/// Maps to: CC `mcpSocketClient.ts:487-491` `createMcpSocketClient`.
pub fn create_mcp_socket_client(context: ClaudeForChromeContext) -> McpSocketClient {
    McpSocketClient::new(context)
}
