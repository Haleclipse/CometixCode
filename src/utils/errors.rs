//! Maps to: CC `utils/errors.ts`.
//!
//! Configuration parse errors and abort classification are ported here.
//! Other official error classes remain to be added with their owning slices.

/// Maps to: CC `utils/errors.ts` `AbortError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbortError {
    pub message: String,
}

impl AbortError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl Default for AbortError {
    fn default() -> Self {
        Self::new("AbortError")
    }
}

impl std::fmt::Display for AbortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AbortError {}

/// Maps to: CC `utils/errors.ts:51-61` `ShellError`.
///
/// Carries the shell result a failed command produced. CC's constructor sets
/// the message to the fixed `"Shell command failed"`; the parts a consumer
/// actually renders (`Exit code N`, interruption notice, stderr, stdout) are
/// assembled by `tool_errors::get_error_parts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellError {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    pub interrupted: bool,
}

impl ShellError {
    pub fn new(
        stdout: impl Into<String>,
        stderr: impl Into<String>,
        code: i32,
        interrupted: bool,
    ) -> Self {
        Self {
            stdout: stdout.into(),
            stderr: stderr.into(),
            code,
            interrupted,
        }
    }
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // CC: `super('Shell command failed')`.
        write!(f, "Shell command failed")
    }
}

impl std::error::Error for ShellError {}

/// Maps to: CC `utils/errors.ts` `isAbortError` — true for our [`AbortError`],
/// SDK `APIUserAbortError` (`ApiError::UserAbort`), or errors named `AbortError`.
///
/// Also treats `with_retry::RetryableError::Aborted` (and its
/// `CannotRetryError` wrapper) as abort: Rust `with_retry` returns that shape
/// where TS `withRetry` throws `APIUserAbortError` directly.
pub fn is_abort_error(error: &anyhow::Error) -> bool {
    for cause in error.chain() {
        if cause.downcast_ref::<AbortError>().is_some()
            || cause
                .downcast_ref::<crate::utils::read_file_in_range::ReadFileInRangeError>()
                .is_some_and(|error| {
                    matches!(
                        error,
                        crate::utils::read_file_in_range::ReadFileInRangeError::AbortedBeforeIo
                            | crate::utils::read_file_in_range::ReadFileInRangeError::Aborted
                    )
                })
        {
            return true;
        }
        if cause
            .downcast_ref::<anthropic_sdk::ApiError>()
            .is_some_and(|api| matches!(api, anthropic_sdk::ApiError::UserAbort { .. }))
        {
            return true;
        }
        if let Some(cannot_retry) =
            cause.downcast_ref::<crate::services::api::with_retry::CannotRetryError>()
        {
            if matches!(
                &cannot_retry.original_error,
                crate::services::api::with_retry::RetryableError::Aborted
            ) {
                return true;
            }
        }
        if cause
            .downcast_ref::<crate::services::api::with_retry::RetryableError>()
            .is_some_and(|e| matches!(e, crate::services::api::with_retry::RetryableError::Aborted))
        {
            return true;
        }
    }
    false
}

/// Maps to: CC `utils/errors.ts:128-133` `getErrnoCode` for the native Rust
/// error identities exercised by filesystem tools.
pub fn get_errno_code(error: &anyhow::Error) -> Option<&'static str> {
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io_errno_code(io);
        }
        if let Some(range) =
            cause.downcast_ref::<crate::utils::read_file_in_range::ReadFileInRangeError>()
        {
            if let Some(io) = range.io_error() {
                return io_errno_code(io);
            }
        }
    }
    None
}

pub(crate) fn io_errno_code(error: &std::io::Error) -> Option<&'static str> {
    if let Some(fs_error) = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<crate::utils::fs_operations::FsError>())
    {
        return Some(fs_error.code);
    }
    #[cfg(unix)]
    if let Some(raw) = error.raw_os_error() {
        return Some(match raw {
            libc::ENOENT => "ENOENT",
            libc::EACCES => "EACCES",
            libc::EPERM => "EPERM",
            libc::EEXIST => "EEXIST",
            libc::ENOTDIR => "ENOTDIR",
            libc::ENOTEMPTY => "ENOTEMPTY",
            libc::EISDIR => "EISDIR",
            libc::ELOOP => "ELOOP",
            libc::ENAMETOOLONG => "ENAMETOOLONG",
            libc::ENOSPC => "ENOSPC",
            libc::EROFS => "EROFS",
            libc::EMFILE => "EMFILE",
            libc::ENFILE => "ENFILE",
            libc::EFBIG => "EFBIG",
            libc::EBADF => "EBADF",
            libc::EINVAL => "EINVAL",
            libc::EIO => "EIO",
            libc::EINTR => "EINTR",
            _ => return errno_code_for_kind(error.kind()),
        });
    }
    errno_code_for_kind(error.kind())
}

fn errno_code_for_kind(kind: std::io::ErrorKind) -> Option<&'static str> {
    Some(match kind {
        std::io::ErrorKind::NotFound => "ENOENT",
        std::io::ErrorKind::PermissionDenied => "EACCES",
        std::io::ErrorKind::AlreadyExists => "EEXIST",
        std::io::ErrorKind::NotADirectory => "ENOTDIR",
        std::io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        std::io::ErrorKind::IsADirectory => "EISDIR",
        std::io::ErrorKind::BrokenPipe => "EPIPE",
        _ => return None,
    })
}

/// Native Rust projection of Node's path/operation-bearing filesystem error
/// display. Errno classification remains based on the typed I/O error rather
/// than localized message matching.
pub(crate) fn format_native_file_error(
    error: &std::io::Error,
    operation: &str,
    path: Option<&std::path::Path>,
) -> String {
    let suffix = path
        .map(|path| format!(" '{}'", path.display()))
        .unwrap_or_default();
    let code = io_errno_code(error).unwrap_or("EIO");
    let message = match code {
        "EPERM" => "operation not permitted",
        "ENAMETOOLONG" => "name too long",
        "ENOSPC" => "no space left on device",
        "EROFS" => "read-only file system",
        "EMFILE" => "too many open files",
        "ENFILE" => "file table overflow",
        "EFBIG" => "file too large",
        "EBADF" => "bad file descriptor",
        "EINVAL" => "invalid argument",
        "EINTR" => "interrupted system call",
        "EIO" if error.raw_os_error() == Some(libc::EIO) => "i/o error",
        "ELOOP" => "too many symbolic links encountered",
        "ENOTEMPTY" => "directory not empty",
        _ => match error.kind() {
            std::io::ErrorKind::NotFound => "no such file or directory",
            std::io::ErrorKind::PermissionDenied => "permission denied",
            std::io::ErrorKind::AlreadyExists => "file already exists",
            std::io::ErrorKind::NotADirectory => "not a directory",
            std::io::ErrorKind::IsADirectory => "illegal operation on a directory",
            _ => return format!("{code}: {error}, {operation}{suffix}"),
        },
    };
    format!("{code}: {message}, {operation}{suffix}")
}

/// Maps to: CC `utils/errors.ts:139-141` `isENOENT`.
pub fn is_enoent(error: &anyhow::Error) -> bool {
    get_errno_code(error) == Some("ENOENT")
}

/// Maps to: CC `utils/errors.ts:186-195` `isFsInaccessible`.
/// Native I/O errors carry Node's `code` through the existing errno projection.
pub fn is_fs_inaccessible(error: &std::io::Error) -> bool {
    matches!(
        io_errno_code(error),
        Some("ENOENT" | "EACCES" | "EPERM" | "ENOTDIR" | "ELOOP")
    )
}

/// Maps to: CC `utils/errors.ts` `ConfigParseError`.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigParseError {
    pub message: String,
    pub file_path: String,
    pub default_config: serde_json::Value,
}

impl ConfigParseError {
    pub fn new(
        message: impl Into<String>,
        file_path: impl Into<String>,
        default_config: serde_json::Value,
    ) -> Self {
        Self {
            message: message.into(),
            file_path: file_path.into(),
            default_config,
        }
    }
}

impl std::fmt::Display for ConfigParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ConfigParseError {}

/// Maps to: CC `utils/errors.ts:93-100`
/// `TelemetrySafeError_I_VERIFIED_THIS_IS_NOT_CODE_OR_FILEPATHS`, whose
/// `name` is `'TelemetrySafeError'`. `telemetry_message` defaults to the
/// message, as CC's constructor does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelemetrySafeError {
    pub message: String,
    pub telemetry_message: String,
}

impl TelemetrySafeError {
    pub fn new(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            telemetry_message: message.clone(),
            message,
        }
    }
}

impl std::fmt::Display for TelemetrySafeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for TelemetrySafeError {}

/// The `TypeError` the JS engine throws where CC's code reads a property of
/// `null`/`undefined` or calls a method a value does not have, with V8's
/// message (`Cannot read properties of undefined (reading 'replace')`,
/// `s.replace is not a function`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsTypeError {
    pub message: String,
}

impl JsTypeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for JsTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JsTypeError {}

/// What the MCP SDK rejects a request with when it is no `McpError`: an error
/// of its transports, of the `fetch` under them, or of the result's schema.
/// It is put over rmcp's own error as its context, where there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSdkError {
    /// `constructor.name`.
    pub class: &'static str,
    pub message: String,
}

impl std::fmt::Display for McpSdkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// JS `String(e)` of a thrown `Error`: `${e.name}: ${e.message}`, for the
/// error classes the port carries as types; anything else is a plain
/// `Error`.
///
/// - The MCP SDK's `McpError` is named `McpError` and says `MCP error
///   ${code}: ${message}` (`@modelcontextprotocol/sdk` `types.js:2016-2022`;
///   its `UrlElicitationRequiredError` subclass keeps the name). It is also
///   what the SDK rejects a timed-out request (-32001, `Request timed out`),
///   an aborted one (-32001, `String(signal.reason)`) and a closed
///   connection (-32000, `Connection closed`) with (`shared/protocol.js`
///   `timeoutHandler`, `cancel`, `_onclose`).
/// - [`TelemetrySafeError`], `ImageResizeError` (`imageResizer.ts:37-42`),
///   the MCP client's `McpAuthError`, `McpSessionExpiredError` and
///   `McpToolCallError` (`services/mcp/client.ts:152-186`), and
///   `@ant/claude-for-chrome-mcp`'s `SocketConnectionError`
///   (`mcpSocketClient.ts:13-18`) set their own names.
/// - [`McpSdkError`] is what an MCP request rejects with otherwise.
/// - [`JsTypeError`] is the engine's own `TypeError`.
pub fn js_error_string(error: &anyhow::Error) -> String {
    let (name, message) = js_error_name_and_message(error);
    format!("{name}: {message}")
}

/// [`js_error_string`]'s `e.name` and `e.message`.
pub fn js_error_name_and_message(error: &anyhow::Error) -> (&'static str, String) {
    use crate::services::mcp::client::{McpAuthError, McpSessionExpiredError, McpToolCallError};
    if let Some(message) = mcp_error_message(error) {
        return ("McpError", message);
    }
    if let Some(error) = error.downcast_ref::<McpAuthError>() {
        return ("McpAuthError", error.to_string());
    }
    if let Some(error) = error.downcast_ref::<McpSessionExpiredError>() {
        return ("McpSessionExpiredError", error.to_string());
    }
    if let Some(error) = error.downcast_ref::<McpToolCallError>() {
        return ("McpToolCallError", error.to_string());
    }
    if let Some(error) = error.downcast_ref::<TelemetrySafeError>() {
        return ("TelemetrySafeError", error.to_string());
    }
    if let Some(error) = error.downcast_ref::<JsTypeError>() {
        return ("TypeError", error.to_string());
    }
    if let Some(error) = error.downcast_ref::<McpSdkError>() {
        // Neither `StreamableHTTPError` (`client/streamableHttp.js:12-16`)
        // nor `UnauthorizedError` (`client/auth.js:7-11`) sets a `name`.
        let name = match error.class {
            "StreamableHTTPError" | "UnauthorizedError" => "Error",
            class => class,
        };
        return (name, error.message.clone());
    }
    if let Some(error) = error.downcast_ref::<crate::utils::image_resizer::ImageResizeError>() {
        return ("ImageResizeError", error.to_string());
    }
    if let Some(error) = error
        .downcast_ref::<crate::utils::claude_for_chrome_mcp::mcp_socket_client::SocketConnectionError>()
    {
        return ("SocketConnectionError", error.to_string());
    }
    ("Error", error.to_string())
}

/// The message of the MCP SDK's `McpError` an rmcp error stands for, a
/// request's or the connection's `initialize`: the four cases listed on
/// [`js_error_string`]; `None` for any other error.
pub fn mcp_error_message(error: &anyhow::Error) -> Option<String> {
    use rmcp::service::{ClientInitializeError, ServiceError};
    if let Some(error) = error.downcast_ref::<rmcp::ErrorData>() {
        return Some(format!("MCP error {}: {}", error.code.0, error.message));
    }
    match error.downcast_ref::<ClientInitializeError>() {
        Some(ClientInitializeError::JsonRpcError(error)) => {
            return Some(format!("MCP error {}: {}", error.code.0, error.message));
        }
        Some(ClientInitializeError::ConnectionClosed(_)) => {
            return Some("MCP error -32000: Connection closed".to_string());
        }
        _ => {}
    }
    match error.downcast_ref::<ServiceError>()? {
        ServiceError::McpError(error) => {
            Some(format!("MCP error {}: {}", error.code.0, error.message))
        }
        ServiceError::Timeout { .. } => Some("MCP error -32001: Request timed out".to_string()),
        ServiceError::Cancelled { reason } => Some(format!(
            "MCP error -32001: {}",
            reason.as_deref().unwrap_or_default()
        )),
        ServiceError::TransportClosed => Some("MCP error -32000: Connection closed".to_string()),
        _ => None,
    }
}

/// Maps to: CC `utils/errors.ts:111-113` `toError`.
/// L1 preserves existing Error fields; other JS values become a built-in Error
/// using the canonical String conversion and a native stack carrier.
pub fn to_error(error: crate::utils::log::McpLogError) -> crate::utils::log::LogError {
    match error {
        crate::utils::log::McpLogError::Error(error) => error,
        other => crate::utils::log::LogError::new(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errno_helpers_match_official_typed_native_errors() {
        let direct = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "localized text is irrelevant",
        ));
        assert_eq!(get_errno_code(&direct), Some("ENOENT"));
        assert!(is_enoent(&direct));

        let range = anyhow::Error::new(crate::utils::read_file_in_range::ReadFileInRangeError::Io(
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "localized"),
        ));
        assert_eq!(get_errno_code(&range), Some("EACCES"));
        assert!(!is_enoent(&range));
    }

    #[test]
    fn is_abort_error_matches_abort_error_and_sdk_user_abort() {
        assert!(is_abort_error(&anyhow::Error::new(AbortError::default())));
        assert!(is_abort_error(&anyhow::Error::new(
            crate::utils::read_file_in_range::ReadFileInRangeError::AbortedBeforeIo,
        )));
        assert!(is_abort_error(&anyhow::Error::new(
            anthropic_sdk::ApiError::UserAbort {
                message: "Request was aborted.".to_owned(),
            },
        )));
        assert!(!is_abort_error(&anyhow::anyhow!("prompt is too long")));
    }
    #[test]
    fn to_error_matches_official_existing_identity_and_unknown_coercion() {
        use crate::utils::log::{LogError, McpLogError};
        let original = LogError {
            name: "TypeError".into(),
            message: "bad".into(),
            stack: Some("original stack".into()),
            axios: None,
        };
        assert_eq!(to_error(McpLogError::Error(original.clone())), original);
        let object = to_error(McpLogError::Value(
            serde_json::json!({"message":"not Error"}),
        ));
        assert_eq!(object.name, "Error");
        assert_eq!(object.message, "[object Object]");
        assert!(
            object
                .stack
                .as_deref()
                .unwrap()
                .starts_with("Error: [object Object]")
        );
        assert_eq!(to_error(McpLogError::Undefined).message, "undefined");
    }

    #[test]
    fn js_error_string_matches_official_string_of_the_thrown_errors() {
        // `String(e)` of what Node and Bun print for the same errors.
        use rmcp::service::ServiceError;
        let invalid = || rmcp::ErrorData::invalid_params("Unknown prompt", None);
        let cases = [
            (
                anyhow::Error::new(invalid()),
                "McpError: MCP error -32602: Unknown prompt",
            ),
            (
                anyhow::Error::new(ServiceError::McpError(invalid())),
                "McpError: MCP error -32602: Unknown prompt",
            ),
            (
                anyhow::Error::new(ServiceError::Timeout {
                    timeout: std::time::Duration::from_secs(60),
                }),
                "McpError: MCP error -32001: Request timed out",
            ),
            (
                anyhow::Error::new(ServiceError::TransportClosed),
                "McpError: MCP error -32000: Connection closed",
            ),
            (
                // CC `client.ts:1697-1701`.
                anyhow::Error::new(TelemetrySafeError::new(
                    "MCP server \"docs\" is not connected",
                )),
                "TelemetrySafeError: MCP server \"docs\" is not connected",
            ),
            (
                // CC `imageResizer.ts:174-180`.
                anyhow::Error::new(
                    crate::utils::image_resizer::maybe_resize_and_downsample_image_buffer(
                        &[],
                        0,
                        "png",
                    )
                    .unwrap_err(),
                ),
                "ImageResizeError: Image file is empty (0 bytes)",
            ),
            (
                anyhow::anyhow!("prompt expansion failed"),
                "Error: prompt expansion failed",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(js_error_string(&error), expected);
        }
    }
}
