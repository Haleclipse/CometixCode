//! Maps to: CC `utils/claudeInChrome/chromeNativeHost.ts`.
//!
//! The native messaging host Chrome starts through the manifest
//! `setup.rs#install_chrome_native_host_manifest` writes (CC
//! `entrypoints/cli.tsx:84-90`, `--chrome-native-host`). It speaks Chrome's
//! native messaging protocol on stdin and stdout — a 4-byte little-endian
//! length, then that many bytes of UTF-8 JSON — and listens on the bridge
//! socket (`common.rs#get_secure_socket_path`, a named pipe on Windows) for
//! the MCP servers, framed the same way: their tool requests go to Chrome,
//! and Chrome's tool responses and notifications go to every one of them.
//!
//! Runtime mapping: the fast path's `current_thread` runtime is the
//! process's one event loop. The server's accept loop and each MCP client
//! are tasks on it that share the host's client table, as CC's socket
//! handlers share `this`. A client's `socket.write`s queue for a writer task
//! of its own, as Node buffers them, so a slow reader never holds up its
//! reads or the host. The process never enters an `AsyncLocalStorage`
//! store, so these spawns carry no `AsyncContextSnapshot` (PORTING.md A5).
//!
//! What is forwarded stays the value `JSON.parse` gave (`JsoncValue`) until
//! it is stringified again, so text such as a lone surrogate passes through
//! as `JSON.stringify` writes it.
//!
//! Not ported: `isRunning` and `getClientCount`, which nothing calls.
//!
//! Diagnostics differ (stderr, and the internal audience's log file):
//! `console.error` prints a caught error by `util.inspect` — its stack, and
//! for a Node system error its own `code`/`errno`/`syscall` — where this
//! prints its text; the log file's JSON renders an error as `{}`, without
//! those own fields. Writes to stdout block until the pipe takes them, as
//! Node's do on Linux.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, JoinSet};

use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::json::JsoncValue;
use crate::utils::node_os::homedir;
use crate::utils::slow_operations::{json_parse, json_stringify};

use super::common::get_secure_socket_path;
#[cfg(unix)]
use super::common::get_socket_dir;

/// Maps to: CC `chromeNativeHost.ts:26` `VERSION`.
const VERSION: &str = "1.0.0";
/// Maps to: CC `chromeNativeHost.ts:27` `MAX_MESSAGE_SIZE`: 1MB - Max
/// message size that can be sent to Chrome.
const MAX_MESSAGE_SIZE: usize = 1024 * 1024;

/// Maps to: CC `chromeNativeHost.ts:29-32` `LOG_FILE`, kept only by the
/// internal audience (`USER_TYPE === 'ant'`). A test build never writes it,
/// as it is under the host's home directory.
static LOG_FILE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    (!cfg!(test) && has_internal_capability(InternalCapability::Tools)).then(|| {
        homedir()
            .join(".claude")
            .join("debug")
            .join("chrome-native-host.txt")
    })
});

/// `Date.now()`.
fn date_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// One of `log`'s rest arguments: CC passes strings and caught errors.
enum LogArg {
    /// A string, which `console.error` prints as it is.
    Text(String),
    /// A caught error, by its text (`Error: …`).
    Error(String),
}

/// Maps to: CC `chromeNativeHost.ts:34-46` `log`: one line on stderr, and
/// for the internal audience one in the log file.
fn log(message: &str, args: &[LogArg]) {
    if let Some(log_file) = LOG_FILE.as_ref() {
        let timestamp =
            crate::utils::js_date::date_to_iso_string(date_now() as f64).unwrap_or_default();
        let formatted_args = if args.is_empty() {
            String::new()
        } else {
            let args = Value::Array(
                args.iter()
                    .map(|arg| match arg {
                        LogArg::Text(text) => Value::String(text.clone()),
                        LogArg::Error(_) => Value::Object(Map::new()),
                    })
                    .collect(),
            );
            format!(" {}", json_stringify(&args, 0))
        };
        let log_line =
            format!("[{timestamp}] [Claude Chrome Native Host] {message}{formatted_args}\n");
        // Fire-and-forget: logging is best-effort and callers (including event
        // handlers) don't await
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_file)
            .and_then(|mut file| file.write_all(log_line.as_bytes()));
    }
    let mut line = format!("[Claude Chrome Native Host] {message}");
    for arg in args {
        let (LogArg::Text(text) | LogArg::Error(text)) = arg;
        line.push(' ');
        line.push_str(text);
    }
    line.push('\n');
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// Maps to: CC `chromeNativeHost.ts:50-57` `sendChromeMessage`: one message
/// to Chrome on stdout (Chrome native messaging protocol), after its length.
pub fn send_chrome_message(message: &str) {
    let json_bytes = message.as_bytes();
    let length_buffer = (json_bytes.len() as u32).to_le_bytes();

    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(&length_buffer);
    let _ = stdout.write_all(json_bytes);
    let _ = stdout.flush();
}

/// Maps to: CC `chromeNativeHost.ts:59-82` `runChromeNativeHost`: starts the
/// socket server, handles Chrome's messages one at a time until stdin ends
/// or carries a bad length, then stops the server. Fails when the server
/// cannot start, as CC's `start()` rejects.
pub async fn run_chrome_native_host() -> std::io::Result<()> {
    log("Initializing...", &[]);

    let mut host = ChromeNativeHost::new();
    let mut message_reader = ChromeMessageReader::new();

    // Start the native host server
    host.start().await?;

    // Process messages from Chrome until stdin closes
    loop {
        let Some(message) = message_reader.read().await else {
            // stdin closed, Chrome disconnected
            break;
        };

        host.handle_message(&message);
    }

    // Stop the server
    host.stop().await;

    // `cli.tsx` returns here, and Node runs on while the reader's stdin
    // listeners are attached: after a bad length the process ends only when
    // Chrome closes stdin, nothing that arrives meanwhile being handled.
    if !message_reader.closed {
        let _ = tokio::io::copy(&mut message_reader.stdin, &mut tokio::io::sink()).await;
    }
    Ok(())
}

/// Maps to: CC `chromeNativeHost.ts:84-90` `messageSchema`
/// (`z.object({ type: z.string() }).passthrough()`, zod 3) and its
/// `safeParse` of what `JSON.parse` gave: the object, `type` first and the
/// other own keys in their order (zod 3 drops a `__proto__` key), or the
/// error's `message` — zod 3's issues as indented JSON.
fn message_schema_safe_parse(raw_message: &JsoncValue) -> Result<JsoncValue, String> {
    // zod 3's `getParsedType`, by the parsed value's kind.
    fn parsed_type(value: &JsoncValue) -> &'static str {
        match value.kind {
            1 => "object",
            3 => "array",
            7 => "null",
            8 | 9 => "boolean",
            10 => "string",
            11 => "number",
            _ => "unknown",
        }
    }

    let (expected, received, path) = if raw_message.kind == 1 {
        match raw_message.get_property("type") {
            Some(message_type) if message_type.kind == 10 => {
                let type_key: Vec<u16> = "type".encode_utf16().collect();
                let proto_key: Vec<u16> = "__proto__".encode_utf16().collect();
                let mut properties = vec![(type_key.clone(), message_type.clone())];
                properties.extend(
                    raw_message
                        .properties
                        .iter()
                        .filter(|(key, _)| *key != type_key && *key != proto_key)
                        .cloned(),
                );
                return Ok(JsoncValue::object(properties));
            }
            message_type => (
                "string",
                message_type.map_or("undefined", parsed_type),
                vec!["type"],
            ),
        }
    } else {
        ("object", parsed_type(raw_message), Vec::new())
    };
    let message = if received == "undefined" {
        "Required".to_owned()
    } else {
        format!("Expected {expected}, received {received}")
    };
    Err(json_stringify(
        &json!([{
            "code": "invalid_type",
            "expected": expected,
            "received": received,
            "path": path,
            "message": message,
        }]),
        2,
    ))
}

/// Maps to: CC `chromeNativeHost.ts:97-101` `McpClient`. The socket itself
/// belongs to the client's task; the host keeps the means to write to it and
/// to destroy it.
struct McpClient {
    /// `socket.write`: frames for the client's writer, in order.
    writes: mpsc::UnboundedSender<Vec<u8>>,
    /// `socket.destroy()`.
    destroy: Arc<Notify>,
}

/// What CC's socket handlers share with the host through `this`.
struct SharedState {
    /// `mcpClients`, in insertion order (ids only grow).
    mcp_clients: BTreeMap<u64, McpClient>,
    next_client_id: u64,
    /// The server's connections, which `server.close()` waits for.
    connections: JoinSet<()>,
}

/// Maps to: CC `chromeNativeHost.ts:103-434` `ChromeNativeHost`.
struct ChromeNativeHost {
    shared: Arc<Mutex<SharedState>>,
    /// `server`: its accept loop.
    server: Option<JoinHandle<()>>,
    running: bool,
    socket_path: Option<String>,
}

impl ChromeNativeHost {
    fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(SharedState {
                mcp_clients: BTreeMap::new(),
                next_client_id: 1,
                connections: JoinSet::new(),
            })),
            server: None,
            running: false,
            socket_path: None,
        }
    }

    /// Maps to: CC `chromeNativeHost.ts:110-191` `start`: on Unix, prepares
    /// the socket directory (owner-only) and removes the sockets of
    /// processes that have exited; then listens, and on Unix makes the
    /// socket owner-only.
    async fn start(&mut self) -> std::io::Result<()> {
        if self.running {
            return Ok(());
        }

        let socket_path = get_secure_socket_path();
        self.socket_path = Some(socket_path.clone());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let socket_dir = PathBuf::from(get_socket_dir());

            // Migrate legacy socket: if socket dir path exists as a file/socket, remove it
            if let Ok(dir_stats) = tokio::fs::metadata(&socket_dir).await {
                if !dir_stats.is_dir() {
                    let _ = tokio::fs::remove_file(&socket_dir).await;
                }
            }
            // Doesn't exist, that's fine

            // Create socket directory with secure permissions
            tokio::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&socket_dir)
                .await
                .map_err(|error| {
                    crate::utils::fs_operations::native_fs_error(error, "mkdir", &socket_dir, None)
                })?;

            // Fix perms if directory already existed
            let _ = tokio::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700))
                .await;

            // Clean up stale sockets
            let mut files = Vec::new();
            let scanned = async {
                let mut entries = tokio::fs::read_dir(&socket_dir).await?;
                while let Some(entry) = entries.next_entry().await? {
                    files.push(entry.file_name());
                }
                std::io::Result::Ok(())
            }
            .await;
            // Ignore errors scanning directory
            if scanned.is_ok() {
                // Node's `readdir` order.
                files.sort();
                for file in files {
                    let name = file.to_string_lossy();
                    if !name.ends_with(".sock") {
                        continue;
                    }
                    let pid = crate::utils::string_utils::js_parse_int(
                        &name.replacen(".sock", "", 1),
                        Some(10),
                    );
                    if pid.is_nan() {
                        continue;
                    }
                    // `process.kill(pid, 0)`, which throws when the process
                    // is gone, signalling it is not permitted, or the pid is
                    // not an int32.
                    let alive = pid == f64::from(pid as i32)
                        && crate::utils::native_installer::pid_lock::is_process_running_platform(
                            pid as i32,
                        );
                    if !alive {
                        // Process is dead, remove stale socket
                        let _ = tokio::fs::remove_file(socket_dir.join(&file)).await;
                        log(
                            &format!(
                                "Removed stale socket for PID {}",
                                crate::utils::zod::javascript_number_to_string(pid)
                            ),
                            &[],
                        );
                    }
                }
            }
        }

        log(&format!("Creating socket listener: {socket_path}"), &[]);

        let server_error = |error: std::io::Error| {
            log(
                "Socket server error:",
                &[LogArg::Error(format!("Error: {error}"))],
            );
            error
        };

        #[cfg(unix)]
        {
            let listener = tokio::net::UnixListener::bind(&socket_path).map_err(server_error)?;
            log("Socket server listening for connections", &[]);
            self.running = true;

            let shared = Arc::clone(&self.shared);
            self.server = Some(tokio::spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((socket, _)) => handle_mcp_client(&shared, socket),
                        Err(error) => {
                            server_error(error);
                            tokio::task::yield_now().await;
                        }
                    }
                }
            }));
        }

        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;

            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&socket_path)
                .map_err(server_error)?;
            log("Socket server listening for connections", &[]);
            self.running = true;

            let shared = Arc::clone(&self.shared);
            let pipe_name = socket_path.clone();
            self.server = Some(tokio::spawn(async move {
                loop {
                    let connected = server.connect().await;
                    // As libuv's pipe server does, each accept is followed
                    // by a new instance of the pipe for the next client, and
                    // an instance that failed to connect or be created is
                    // dropped and replaced without reporting it.
                    let next = loop {
                        match ServerOptions::new().create(&pipe_name) {
                            Ok(next) => break next,
                            Err(_) => tokio::task::yield_now().await,
                        }
                    };
                    let socket = std::mem::replace(&mut server, next);
                    if connected.is_ok() {
                        handle_mcp_client(&shared, socket);
                    }
                }
            }));
        }

        // Set permissions on Unix (after listen resolves so socket file exists)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            match tokio::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))
                .await
            {
                Ok(()) => log("Socket permissions set to 0600", &[]),
                Err(error) => {
                    let error = crate::utils::fs_operations::native_fs_error(
                        error,
                        "chmod",
                        std::path::Path::new(&socket_path),
                        None,
                    );
                    log(
                        "Failed to set socket permissions:",
                        &[LogArg::Error(format!("Error: {error}"))],
                    );
                }
            }
        }

        Ok(())
    }

    /// Maps to: CC `chromeNativeHost.ts:193-235` `stop`: destroys every MCP
    /// client, closes the server once they have closed, and on Unix removes
    /// the socket, and the socket directory when nothing else is in it.
    async fn stop(&mut self) {
        if !self.running {
            return;
        }

        // Close all MCP clients
        let mut connections = {
            let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            for client in state.mcp_clients.values() {
                client.destroy.notify_one();
            }
            state.mcp_clients.clear();
            std::mem::take(&mut state.connections)
        };

        // Close server
        if let Some(server) = self.server.take() {
            server.abort();
            // Node's `server.close()` calls back as soon as `destroy()` has
            // dropped its connection count, before their `close` events; this
            // waits for those handlers, which only orders the logs differently.
            while connections.join_next().await.is_some() {}
        }

        // Cleanup socket file
        #[cfg(unix)]
        {
            if let Some(socket_path) = &self.socket_path {
                if tokio::fs::remove_file(socket_path).await.is_ok() {
                    log("Cleaned up socket file", &[]);
                }
                // ENOENT is fine, ignore

                // Remove directory if empty
                let socket_dir = get_socket_dir();
                if let Ok(mut remaining) = tokio::fs::read_dir(&socket_dir).await {
                    if matches!(remaining.next_entry().await, Ok(None))
                        && tokio::fs::remove_dir(&socket_dir).await.is_ok()
                    {
                        log("Removed empty socket directory", &[]);
                    }
                }
            }
        }

        self.running = false;
    }

    /// Maps to: CC `chromeNativeHost.ts:245-352` `handleMessage` (async in
    /// CC, awaiting nothing): answers `ping` and `get_status`, passes
    /// `tool_response` and `notification` (without their `type`) to every MCP
    /// client, and answers anything else, or a message that is not JSON or
    /// has no string `type`, with an error.
    fn handle_message(&self, message_json: &str) {
        let raw_message = match json_parse(message_json) {
            Ok(raw_message) => raw_message,
            Err(error) => {
                log(
                    "Invalid JSON from Chrome:",
                    &[LogArg::Text(error.to_string())],
                );
                send_chrome_message(&json_stringify(
                    &json!({
                        "type": "error",
                        "error": "Invalid message format",
                    }),
                    0,
                ));
                return;
            }
        };
        let message = match message_schema_safe_parse(&raw_message) {
            Ok(message) => message,
            Err(error) => {
                log("Invalid message from Chrome:", &[LogArg::Text(error)]);
                send_chrome_message(&json_stringify(
                    &json!({
                        "type": "error",
                        "error": "Invalid message format",
                    }),
                    0,
                ));
                return;
            }
        };
        // The type as a Rust string, a lone surrogate in it as U+FFFD: only
        // the logs and the unknown-type error show it.
        let message_type = message
            .get_property("type")
            .and_then(JsoncValue::as_str)
            .unwrap_or_default()
            .to_owned();

        log(
            &format!("Handling Chrome message type: {message_type}"),
            &[],
        );

        match message_type.as_str() {
            "ping" => {
                log("Responding to ping", &[]);

                send_chrome_message(&json_stringify(
                    &json!({
                        "type": "pong",
                        "timestamp": date_now(),
                    }),
                    0,
                ));
            }

            "get_status" => {
                send_chrome_message(&json_stringify(
                    &json!({
                        "type": "status_response",
                        "native_host_version": VERSION,
                    }),
                    0,
                ));
            }

            "tool_response" | "notification" => {
                let is_tool_response = message_type == "tool_response";
                let state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                if !state.mcp_clients.is_empty() {
                    log(
                        &format!(
                            "Forwarding {} to {} MCP clients",
                            if is_tool_response {
                                "tool response"
                            } else {
                                "notification"
                            },
                            state.mcp_clients.len()
                        ),
                        &[],
                    );

                    // Extract the data portion (everything except 'type')
                    let data = json_stringify(&message.object_rest(&["type"]), 0).into_bytes();
                    let mut frame = (data.len() as u32).to_le_bytes().to_vec();
                    frame.extend_from_slice(&data);

                    for client in state.mcp_clients.values() {
                        // A write to a destroyed socket does not throw in
                        // Node, so CC's catch (`Failed to send to MCP client
                        // …`) never logs; a client whose writer has ended is
                        // already closing.
                        let _ = client.writes.send(frame.clone());
                    }
                }
            }

            _ => {
                log(&format!("Unknown message type: {message_type}"), &[]);

                send_chrome_message(&json_stringify(
                    &json!({
                        "type": "error",
                        "error": format!("Unknown message type: {message_type}"),
                    }),
                    0,
                ));
            }
        }
    }
}

/// Maps to: CC `chromeNativeHost.ts:354-372` `handleMcpClient`, to the
/// handlers it attaches: enters the client in the table, tells Chrome, and
/// starts the client's task ([`serve_mcp_client`]) as a server connection.
fn handle_mcp_client<S>(shared: &Arc<Mutex<SharedState>>, socket: S)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (writes, write_queue) = mpsc::unbounded_channel();
    let destroy = Arc::new(Notify::new());

    let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
    let client_id = state.next_client_id;
    state.next_client_id += 1;
    state.mcp_clients.insert(
        client_id,
        McpClient {
            writes,
            destroy: Arc::clone(&destroy),
        },
    );
    log(
        &format!(
            "MCP client {client_id} connected. Total clients: {}",
            state.mcp_clients.len()
        ),
        &[],
    );

    // Notify Chrome of connection
    send_chrome_message(&json_stringify(&json!({ "type": "mcp_connected" }), 0));

    // Connections that have closed are not waited for again.
    while state.connections.try_join_next().is_some() {}
    state.connections.spawn(serve_mcp_client(
        Arc::clone(shared),
        client_id,
        socket,
        write_queue,
        destroy,
    ));
}

/// Maps to: CC `chromeNativeHost.ts:374-432`, the client socket's handlers.
/// `data`: whole messages become tool requests for Chrome, a message that is
/// not JSON is logged, and a length of 0 or over [`MAX_MESSAGE_SIZE`]
/// destroys the socket. `error` is logged. `close` — after a destroy, an
/// error, or the client's end, once what is queued for it is written, as
/// Node's socket ends by default (`allowHalfOpen: false`) — removes the
/// client and tells Chrome.
async fn serve_mcp_client<S>(
    shared: Arc<Mutex<SharedState>>,
    client_id: u64,
    socket: S,
    mut write_queue: mpsc::UnboundedReceiver<Vec<u8>>,
    destroy: Arc<Notify>,
) where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(socket);

    // The client's end: what is queued is still written, nothing after it.
    let end = Arc::new(Notify::new());
    let mut writes = tokio::spawn({
        let end = Arc::clone(&end);
        let destroy = Arc::clone(&destroy);
        async move {
            loop {
                let frame = tokio::select! {
                    frame = write_queue.recv() => frame,
                    () = end.notified() => {
                        write_queue.close();
                        write_queue.recv().await
                    }
                };
                let Some(frame) = frame else {
                    return;
                };
                if let Err(error) = writer.write_all(&frame).await {
                    log(
                        &format!("MCP client {client_id} error: Error: {error}"),
                        &[],
                    );
                    destroy.notify_one();
                    return;
                }
            }
        }
    });

    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    let ended = 'socket: loop {
        // A destroyed socket reads nothing more.
        let read = tokio::select! {
            biased;
            () = destroy.notified() => break false,
            read = reader.read(&mut chunk) => read,
        };
        let count = match read {
            Ok(0) => break true,
            Ok(count) => count,
            Err(error) => {
                log(
                    &format!("MCP client {client_id} error: Error: {error}"),
                    &[],
                );
                break false;
            }
        };
        buffer.extend_from_slice(&chunk[..count]);

        // Process complete messages
        while buffer.len() >= 4 {
            let length = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;

            if length == 0 || length > MAX_MESSAGE_SIZE {
                log(
                    &format!("Invalid message length from MCP client {client_id}: {length}"),
                    &[],
                );
                break 'socket false;
            }

            if buffer.len() < 4 + length {
                break; // Wait for more data
            }

            let message_bytes: Vec<u8> = buffer.drain(..4 + length).skip(4).collect();

            let request = match json_parse(&String::from_utf8_lossy(&message_bytes)) {
                Ok(request) => request,
                Err(error) => {
                    log(
                        &format!("Failed to parse tool request from MCP client {client_id}:"),
                        &[LogArg::Error(format!("SyntaxError: {error}"))],
                    );
                    continue;
                }
            };
            let method = request.get_property("method").cloned();
            let params = request.get_property("params").cloned();
            // `${request.method}` throws for a `null` request, and for a
            // method that converts to no string (an own `toString` that is
            // not a function); nothing is forwarded then.
            let method_text = if request.is_null() {
                Err("TypeError: Cannot read properties of null (reading 'method')")
            } else {
                match &method {
                    None => Ok("undefined".to_owned()),
                    Some(method) if method.is_null() => Ok("null".to_owned()),
                    Some(method) => method
                        .array_string()
                        .map_err(|()| "TypeError: Cannot convert object to primitive value"),
                }
            };
            let method_text = match method_text {
                Ok(method_text) => method_text,
                Err(error) => {
                    log(
                        &format!("Failed to parse tool request from MCP client {client_id}:"),
                        &[LogArg::Error(error.to_owned())],
                    );
                    continue;
                }
            };
            log(
                &format!("Forwarding tool request from MCP client {client_id}: {method_text}"),
                &[],
            );

            // Forward to Chrome; an undefined field is left out.
            let mut tool_request = vec![(
                "type".encode_utf16().collect(),
                JsoncValue::from_json(Value::from("tool_request")),
            )];
            if let Some(method) = method {
                tool_request.push(("method".encode_utf16().collect(), method));
            }
            if let Some(params) = params {
                tool_request.push(("params".encode_utf16().collect(), params));
            }
            send_chrome_message(&json_stringify(&JsoncValue::object(tool_request), 0));
        }
    };

    if ended {
        end.notify_one();
        tokio::select! {
            _ = &mut writes => {}
            () = destroy.notified() => writes.abort(),
        }
    } else {
        writes.abort();
    }

    // `close`
    let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
    log(
        &format!(
            "MCP client {client_id} disconnected. Remaining clients: {}",
            state.mcp_clients.len() as i64 - 1
        ),
        &[],
    );
    state.mcp_clients.remove(&client_id);
    drop(state);

    // Notify Chrome of disconnection
    send_chrome_message(&json_stringify(&json!({ "type": "mcp_disconnected" }), 0));
}

/// Maps to: CC `chromeNativeHost.ts:436-527` `ChromeMessageReader`: Chrome's
/// messages from stdin. CC gathers `data` chunks and hands a read the next
/// whole message; reading the length and then exactly that many bytes gives
/// the same messages and the same `null`s.
struct ChromeMessageReader {
    stdin: tokio::io::Stdin,
    /// stdin ended or failed (`end`, `error`).
    closed: bool,
}

impl ChromeMessageReader {
    fn new() -> Self {
        Self {
            stdin: tokio::io::stdin(),
            closed: false,
        }
    }

    /// Maps to: CC `chromeNativeHost.ts:468-526` `tryProcessMessage` and
    /// `read`: the next message (decoded as Node's `toString('utf-8')`), or
    /// `None` once stdin has ended or failed, or for a length of 0 or over
    /// [`MAX_MESSAGE_SIZE`].
    async fn read(&mut self) -> Option<String> {
        if self.closed {
            return None;
        }

        // Need at least 4 bytes for length prefix
        let mut length_buffer = [0; 4];
        if self.stdin.read_exact(&mut length_buffer).await.is_err() {
            self.closed = true;
            return None;
        }
        let length = u32::from_le_bytes(length_buffer) as usize;

        if length == 0 || length > MAX_MESSAGE_SIZE {
            log(&format!("Invalid message length: {length}"), &[]);
            return None;
        }

        // Check if we have the full message
        let mut message_bytes = vec![0; length];
        if self.stdin.read_exact(&mut message_bytes).await.is_err() {
            self.closed = true;
            return None;
        }

        // Extract the message
        Some(String::from_utf8_lossy(&message_bytes).into_owned())
    }
}
