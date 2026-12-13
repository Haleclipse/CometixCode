//! API error constants, classification, and message generation.
//!
//! Maps to: CC `services/api/errors.ts` (full file).
//!
//! This module ports the error handling layer that converts raw API errors
//! (from the Anthropic SDK or third-party providers) into user-facing
//! `AssistantMessage` values. Analytics/telemetry calls are omitted per
//! CometixCode conventions; upstream GrowthBook gates are represented by the
//! hardcoded `utils::feature_flags` switch collection when needed.

use regex::Regex;

use crate::constants::api_limits::{API_PDF_MAX_PAGES, PDF_TARGET_RAW_SIZE};
use crate::utils::format::format_file_size;
use crate::utils::process_env::JsTruthy;

// ---------------------------------------------------------------------------
// Stub types for modules not yet ported
// ---------------------------------------------------------------------------

/// Stub for CC `types/message.AssistantMessage`.
/// TODO(port): Replace with the canonical CometixCode AssistantMessage once
/// `crate::types::message` gains `is_api_error_message`, `error_details`, and
/// `error` fields matching CC `types/message.ts:38-44`.
///
/// Maps to: CC types/message.ts:37-46
#[derive(Debug, Clone)]
pub struct ApiAssistantMessage {
    /// Whether this message was generated from an API error rather than a
    /// successful model response.
    pub is_api_error_message: bool,
    /// The text content blocks of the message.
    pub content: Vec<ApiAssistantContentBlock>,
    /// Raw error details string (e.g., the original API error message for
    /// prompt-too-long). Used by reactive compact retry.
    pub error_details: Option<String>,
    /// Categorized error type for SDK consumers.
    pub error: Option<SdkAssistantMessageError>,
}

/// A simplified content block for error messages.
/// Maps to: CC types — BetaContentBlock text variant
#[derive(Debug, Clone)]
pub struct ApiAssistantContentBlock {
    pub block_type: String,
    pub text: String,
}

/// Maps to: CC `entrypoints/agentSdkTypes.SDKAssistantMessageError`
/// (coreSchemas.ts:1256-1266).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdkAssistantMessageError {
    AuthenticationFailed,
    BillingError,
    RateLimit,
    InvalidRequest,
    ServerError,
    Unknown,
    MaxOutputTokens,
}

impl SdkAssistantMessageError {
    /// Returns the wire-format string matching CC's Zod enum values.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AuthenticationFailed => "authentication_failed",
            Self::BillingError => "billing_error",
            Self::RateLimit => "rate_limit",
            Self::InvalidRequest => "invalid_request",
            Self::ServerError => "server_error",
            Self::Unknown => "unknown",
            Self::MaxOutputTokens => "max_output_tokens",
        }
    }
}

/// Stub for CC `StopReason` — the SDK type `anthropic_sdk::StopReason` should
/// be used once wired. We need the `Refusal` variant for
/// `get_error_message_if_refusal`.
///
/// Maps to: CC @anthropic-ai/sdk BetaStopReason
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiStopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    StopSequence,
    PauseTurn,
    Refusal,
}

/// Compatibility re-export; canonical ownership is `services/claude_ai_limits.rs`.
pub use crate::services::claude_ai_limits::ClaudeAiLimits;

/// Stub for CC `ConnectionErrorDetails` from `services/api/errorUtils.ts:31-35`.
/// TODO(port): Replace once services/api/errorUtils.rs is ported.
///
/// Maps to: CC services/api/errorUtils.ts:31-35
#[derive(Debug, Clone)]
pub struct ConnectionErrorDetails {
    pub code: String,
    pub message: String,
    pub is_ssl_error: bool,
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/errors.ts:54
pub const API_ERROR_MESSAGE_PREFIX: &str = "API Error";

/// Maps to: CC services/api/errors.ts:62
pub const PROMPT_TOO_LONG_ERROR_MESSAGE: &str = "Prompt is too long";

/// Maps to: CC services/api/errors.ts:154
pub const CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE: &str = "Credit balance is too low";

/// Maps to: CC services/api/errors.ts:155
pub const INVALID_API_KEY_ERROR_MESSAGE: &str = "Not logged in \u{00b7} Please run /login";

/// Maps to: CC services/api/errors.ts:156-157
pub const INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL: &str =
    "Invalid API key \u{00b7} Fix external API key";

/// Maps to: CC services/api/errors.ts:158-159
pub const ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH: &str = "Your ANTHROPIC_API_KEY belongs to a disabled organization \u{00b7} Unset the environment variable to use your subscription instead";

/// Maps to: CC services/api/errors.ts:160-161
pub const ORG_DISABLED_ERROR_MESSAGE_ENV_KEY: &str = "Your ANTHROPIC_API_KEY belongs to a disabled organization \u{00b7} Update or unset the environment variable";

/// Maps to: CC services/api/errors.ts:162-163
pub const TOKEN_REVOKED_ERROR_MESSAGE: &str = "OAuth token revoked \u{00b7} Please run /login";

/// Maps to: CC services/api/errors.ts:164-165
pub const CCR_AUTH_ERROR_MESSAGE: &str =
    "Authentication error \u{00b7} This may be a temporary network issue, please try again";

/// Maps to: CC services/api/errors.ts:166
pub const REPEATED_529_ERROR_MESSAGE: &str = "Repeated 529 Overloaded errors";

/// Maps to: CC services/api/errors.ts:167-168
pub const CUSTOM_OFF_SWITCH_MESSAGE: &str =
    "Opus is experiencing high load, please use /model to switch to Sonnet";

/// Maps to: CC services/api/errors.ts:169
pub const API_TIMEOUT_ERROR_MESSAGE: &str = "Request timed out";

/// Maps to: CC services/api/errors.ts:197-198
pub const OAUTH_ORG_NOT_ALLOWED_ERROR_MESSAGE: &str =
    "Your account does not have access to Claude Code. Please run /login.";

/// Maps to: CC `MACRO.FEEDBACK_CHANNEL`, which the bundler injects as a
/// literal (`scripts/build.ts:154`); there is no source module to import.
const FEEDBACK_CHANNEL: &str = "https://github.com/anthropics/claude-code/issues";

/// Maps to: CC bootstrap/state.ts:getIsNonInteractiveSession.
fn get_is_non_interactive_session() -> bool {
    crate::bootstrap::state::get_is_non_interactive_session()
}

// ---------------------------------------------------------------------------
// Helper: create error message
// ---------------------------------------------------------------------------

/// Constructs an `ApiAssistantMessage` representing an API error.
/// Maps to: CC utils/messages.ts:435-458 `createAssistantAPIErrorMessage`
pub fn create_assistant_api_error_message(
    content: &str,
    error: Option<SdkAssistantMessageError>,
    error_details: Option<String>,
) -> ApiAssistantMessage {
    let text = if content.is_empty() {
        "(no content)".to_string()
    } else {
        content.to_string()
    };
    ApiAssistantMessage {
        is_api_error_message: true,
        content: vec![ApiAssistantContentBlock {
            block_type: "text".to_string(),
            text,
        }],
        error_details,
        error,
    }
}

// ---------------------------------------------------------------------------
// Public functions — pure predicates and parsers
// ---------------------------------------------------------------------------

/// Checks whether `text` starts with the API error message prefix.
///
/// Maps to: CC services/api/errors.ts:56-61
pub fn starts_with_api_error_prefix(text: &str) -> bool {
    text.starts_with(API_ERROR_MESSAGE_PREFIX)
        || text.starts_with(&format!(
            "Please run /login \u{00b7} {}",
            API_ERROR_MESSAGE_PREFIX
        ))
}

/// Predicate: does this assistant message represent a prompt-too-long error?
///
/// Maps to: CC services/api/errors.ts:64-77
pub fn is_prompt_too_long_message(msg: &ApiAssistantMessage) -> bool {
    if !msg.is_api_error_message {
        return false;
    }
    msg.content.iter().any(|block| {
        block.block_type == "text" && block.text.starts_with(PROMPT_TOO_LONG_ERROR_MESSAGE)
    })
}

/// Parse actual/limit token counts from a raw prompt-too-long API error
/// message like "prompt is too long: 137500 tokens > 135000 maximum".
/// The raw string may be wrapped in SDK prefixes or JSON envelopes, or
/// have different casing (Vertex), so this is intentionally lenient.
///
/// Maps to: CC services/api/errors.ts:85-96
pub fn parse_prompt_too_long_token_counts(raw_message: &str) -> (Option<u64>, Option<u64>) {
    let re = Regex::new(r"(?i)prompt is too long[^0-9]*(\d+)\s*tokens?\s*>\s*(\d+)").unwrap();
    match re.captures(raw_message) {
        Some(caps) => {
            let actual = caps.get(1).and_then(|m| m.as_str().parse::<u64>().ok());
            let limit = caps.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
            (actual, limit)
        }
        None => (None, None),
    }
}

/// Returns how many tokens over the limit a prompt-too-long error reports,
/// or `None` if the message isn't PTL or its `error_details` are unparseable.
/// Reactive compact uses this gap to jump past multiple groups in one retry
/// instead of peeling one-at-a-time.
///
/// Maps to: CC services/api/errors.ts:104-118
pub fn get_prompt_too_long_token_gap(msg: &ApiAssistantMessage) -> Option<u64> {
    if !is_prompt_too_long_message(msg) || msg.error_details.is_none() {
        return None;
    }
    let details = msg.error_details.as_deref()?;
    let (actual, limit) = parse_prompt_too_long_token_counts(details);
    let actual = actual?;
    let limit = limit?;
    let gap = actual.checked_sub(limit)?;
    if gap > 0 { Some(gap) } else { None }
}

/// Is this raw API error text a media-size rejection that
/// `strip_images_from_messages` can fix?
///
/// Patterns MUST stay in sync with the `get_assistant_message_from_error`
/// branches that populate `error_details` (~L523 PDF, ~L560 image, ~L573
/// many-image) and the `classify_api_error` branches (~L929-946).
///
/// Maps to: CC services/api/errors.ts:133-139
pub fn is_media_size_error(raw: &str) -> bool {
    (raw.contains("image exceeds") && raw.contains("maximum"))
        || (raw.contains("image dimensions exceed") && raw.contains("many-image"))
        || Regex::new(r"maximum of \d+ PDF pages")
            .unwrap()
            .is_match(raw)
}

/// Message-level predicate: is this assistant message a media-size rejection?
///
/// Maps to: CC services/api/errors.ts:147-153
pub fn is_media_size_error_message(msg: &ApiAssistantMessage) -> bool {
    msg.is_api_error_message
        && msg
            .error_details
            .as_deref()
            .map_or(false, is_media_size_error)
}

// ---------------------------------------------------------------------------
// Error message generators (session-context-aware)
// ---------------------------------------------------------------------------

/// Maps to: CC services/api/errors.ts:170-175
pub fn get_pdf_too_large_error_message() -> String {
    let limits = format!(
        "max {} pages, {}",
        API_PDF_MAX_PAGES,
        format_file_size(PDF_TARGET_RAW_SIZE)
    );
    if get_is_non_interactive_session() {
        format!(
            "PDF too large ({limits}). Try reading the file a different way (e.g., extract text with pdftotext)."
        )
    } else {
        format!(
            "PDF too large ({limits}). Double press esc to go back and try again, or use pdftotext to convert to text first."
        )
    }
}

/// Maps to: CC services/api/errors.ts:176-180
pub fn get_pdf_password_protected_error_message() -> &'static str {
    if get_is_non_interactive_session() {
        "PDF is password protected. Try using a CLI tool to extract or convert the PDF."
    } else {
        "PDF is password protected. Please double press esc to edit your message and try again."
    }
}

/// Maps to: CC services/api/errors.ts:181-185
pub fn get_pdf_invalid_error_message() -> &'static str {
    if get_is_non_interactive_session() {
        "The PDF file was not valid. Try converting it to text first (e.g., pdftotext)."
    } else {
        "The PDF file was not valid. Double press esc to go back and try again with a different file."
    }
}

/// Maps to: CC services/api/errors.ts:186-190
pub fn get_image_too_large_error_message() -> &'static str {
    if get_is_non_interactive_session() {
        "Image was too large. Try resizing the image or using a different approach."
    } else {
        "Image was too large. Double press esc to go back and try again with a smaller image."
    }
}

/// Maps to: CC services/api/errors.ts:191-196
pub fn get_request_too_large_error_message() -> String {
    let limits = format!("max {}", format_file_size(PDF_TARGET_RAW_SIZE));
    if get_is_non_interactive_session() {
        format!("Request too large ({limits}). Try with a smaller file.")
    } else {
        format!(
            "Request too large ({limits}). Double press esc to go back and try with a smaller file."
        )
    }
}

/// Maps to: CC services/api/errors.ts:200-204
pub fn get_token_revoked_error_message() -> &'static str {
    if get_is_non_interactive_session() {
        "Your account does not have access to Claude. Please login again or contact your administrator."
    } else {
        TOKEN_REVOKED_ERROR_MESSAGE
    }
}

/// Maps to: CC services/api/errors.ts:206-210
pub fn get_oauth_org_not_allowed_error_message() -> &'static str {
    if get_is_non_interactive_session() {
        "Your organization does not have access to Claude. Please login again or contact your administrator."
    } else {
        OAUTH_ORG_NOT_ALLOWED_ERROR_MESSAGE
    }
}

/// Check if we're in CCR (Claude Code Remote) mode.
///
/// Maps to: CC services/api/errors.ts:217-219
fn is_ccr_mode() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref(),
    )
}

// ---------------------------------------------------------------------------
// Type guard / validation
// ---------------------------------------------------------------------------

/// Type guard to check if a JSON value looks like a valid Message response
/// from the API (has `content` array, `model` string, `usage` object).
///
/// In Rust, deserialization via serde handles most validation, but this is
/// useful for pre-checking untyped `serde_json::Value`.
///
/// Maps to: CC services/api/errors.ts:387-398
pub fn is_valid_api_message(value: &serde_json::Value) -> bool {
    value.is_object()
        && value.get("content").map_or(false, |c| c.is_array())
        && value.get("model").map_or(false, |m| m.is_string())
        && value.get("usage").map_or(false, |u| u.is_object())
}

/// Given a response that doesn't look quite right, see if it contains any
/// known error types we can extract (e.g. Bedrock AmazonError shape).
///
/// Maps to: CC services/api/errors.ts:411-423
pub fn extract_unknown_error_format(value: &serde_json::Value) -> Option<String> {
    // Amazon Bedrock routing errors: { Output: { __type: "..." } }
    value
        .get("Output")
        .and_then(|o| o.get("__type"))
        .and_then(|t| t.as_str())
        .map(String::from)
}

// ---------------------------------------------------------------------------
// Unified error-kind enum for classify + format
// ---------------------------------------------------------------------------

/// Standardized error classification for analytics/datadog tagging.
/// Each variant maps to a string tag in CC's `classifyAPIError`.
///
/// Maps to: CC services/api/errors.ts:965-1161 return values
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorClass {
    Aborted,
    ApiTimeout,
    Repeated529,
    CapacityOffSwitch,
    RateLimit,
    ServerOverload,
    PromptTooLong,
    PdfTooLarge,
    PdfPasswordProtected,
    ImageTooLarge,
    ToolUseMismatch,
    UnexpectedToolResult,
    DuplicateToolUseId,
    InvalidModel,
    CreditBalanceLow,
    InvalidApiKey,
    TokenRevoked,
    OauthOrgNotAllowed,
    AuthError,
    BedrockModelAccess,
    ServerError,
    ClientError,
    SslCertError,
    ConnectionError,
    Unknown,
}

impl ApiErrorClass {
    /// Returns the analytics tag string matching CC's `classifyAPIError` return values.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aborted => "aborted",
            Self::ApiTimeout => "api_timeout",
            Self::Repeated529 => "repeated_529",
            Self::CapacityOffSwitch => "capacity_off_switch",
            Self::RateLimit => "rate_limit",
            Self::ServerOverload => "server_overload",
            Self::PromptTooLong => "prompt_too_long",
            Self::PdfTooLarge => "pdf_too_large",
            Self::PdfPasswordProtected => "pdf_password_protected",
            Self::ImageTooLarge => "image_too_large",
            Self::ToolUseMismatch => "tool_use_mismatch",
            Self::UnexpectedToolResult => "unexpected_tool_result",
            Self::DuplicateToolUseId => "duplicate_tool_use_id",
            Self::InvalidModel => "invalid_model",
            Self::CreditBalanceLow => "credit_balance_low",
            Self::InvalidApiKey => "invalid_api_key",
            Self::TokenRevoked => "token_revoked",
            Self::OauthOrgNotAllowed => "oauth_org_not_allowed",
            Self::AuthError => "auth_error",
            Self::BedrockModelAccess => "bedrock_model_access",
            Self::ServerError => "server_error",
            Self::ClientError => "client_error",
            Self::SslCertError => "ssl_cert_error",
            Self::ConnectionError => "connection_error",
            Self::Unknown => "unknown",
        }
    }
}

// ---------------------------------------------------------------------------
// Intermediate error representation
// ---------------------------------------------------------------------------

/// A provider-agnostic view of an API error, used by both
/// `classify_api_error` and `get_assistant_message_from_error`.
///
/// This is the Rust equivalent of discriminating on `instanceof APIError` /
/// `instanceof APIConnectionError` / `instanceof Error` in the TS source.
/// Callers construct this from `anthropic_sdk::ApiError` or `reqwest::Error`
/// before passing into the classifier.
///
/// Maps to: CC services/api/errors.ts error discrimination pattern
#[derive(Debug, Clone)]
pub enum ApiErrorInfo {
    /// SDK HTTP error with status, message, and optional headers.
    Http {
        status: u16,
        message: String,
        headers: std::collections::HashMap<String, String>,
        body: Option<serde_json::Value>,
    },
    /// Connection error (non-timeout).
    Connection {
        message: String,
        details: Option<ConnectionErrorDetails>,
    },
    /// Connection timeout.
    ConnectionTimeout { message: String },
    /// User aborted the request.
    Aborted { message: String },
    /// Client-side SDK error (serialization, missing auth, etc.)
    Sdk(String),
    /// CC `ImageSizeError` / `ImageResizeError`, thrown while preparing the
    /// request rather than by the API.
    Image(String),
    /// Generic / unknown error.
    Other(String),
}

impl ApiErrorInfo {
    /// CC's `instanceof` view of a thrown value, over the Rust error types
    /// that reach it. `CannotRetryError` is not unwrapped here: its caller
    /// also takes the retry context's model (`claude.ts:2756-2760`).
    pub fn from_error(error: &anyhow::Error) -> Self {
        if let Some(error) = error.downcast_ref::<anthropic_sdk::ApiError>() {
            return Self::from_sdk_error(error);
        }
        if let Some(error) =
            error.downcast_ref::<crate::services::api::with_retry::RetryableError>()
        {
            return error.api_error_info();
        }
        if error
            .downcast_ref::<crate::utils::image_resizer::ImageResizeError>()
            .is_some()
        {
            return Self::Image(error.to_string());
        }
        Self::Other(error.to_string())
    }

    /// The SDK's error classes: `APIConnectionTimeoutError` before its
    /// `APIConnectionError` parent, `APIUserAbortError`, the status-bearing
    /// `APIError`s, and the base `AnthropicError`.
    pub fn from_sdk_error(error: &anthropic_sdk::ApiError) -> Self {
        match error {
            anthropic_sdk::ApiError::ConnectionTimeout { message } => Self::ConnectionTimeout {
                message: message.clone(),
            },
            anthropic_sdk::ApiError::Connection { message, .. } => Self::Connection {
                message: message.clone(),
                details: None,
            },
            anthropic_sdk::ApiError::UserAbort { message } => Self::Aborted {
                message: message.clone(),
            },
            anthropic_sdk::ApiError::Sdk(message) => Self::Sdk(message.clone()),
            error => match error.status() {
                Some(status) => Self::Http {
                    status,
                    message: error.to_string(),
                    headers: error.headers().cloned().unwrap_or_default(),
                    body: error.body().cloned(),
                },
                None => Self::Other(error.to_string()),
            },
        }
    }

    /// The error message string, regardless of variant.
    pub fn message(&self) -> &str {
        match self {
            Self::Http { message, .. } => message,
            Self::Connection { message, .. } => message,
            Self::ConnectionTimeout { message } => message,
            Self::Aborted { message } => message,
            Self::Sdk(msg) => msg,
            Self::Image(msg) => msg,
            Self::Other(msg) => msg,
        }
    }

    /// HTTP status code, if this is an HTTP error.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Response headers, if this is an HTTP error.
    pub fn headers(&self) -> Option<&std::collections::HashMap<String, String>> {
        match self {
            Self::Http { headers, .. } => Some(headers),
            _ => None,
        }
    }

    /// Get a header value (case-insensitive key lookup on the stored map).
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers().and_then(|h| {
            let key_lower = key.to_lowercase();
            h.iter()
                .find(|(k, _)| k.to_lowercase() == key_lower)
                .map(|(_, v)| v.as_str())
        })
    }
}

// ---------------------------------------------------------------------------
// classifyAPIError
// ---------------------------------------------------------------------------

/// Classifies an API error into a specific error type for analytics tracking.
/// Returns a standardized `ApiErrorClass` suitable for Datadog tagging.
///
/// Maps to: CC services/api/errors.ts:965-1161
pub fn classify_api_error(error: &ApiErrorInfo) -> ApiErrorClass {
    let msg = error.message();
    let msg_lower = msg.to_lowercase();

    // Aborted requests
    if msg == "Request was aborted." {
        return ApiErrorClass::Aborted;
    }

    // Timeout errors
    match error {
        ApiErrorInfo::ConnectionTimeout { .. } => return ApiErrorClass::ApiTimeout,
        ApiErrorInfo::Connection { message, .. } if message.to_lowercase().contains("timeout") => {
            return ApiErrorClass::ApiTimeout;
        }
        _ => {}
    }

    // Repeated 529
    if msg.contains(REPEATED_529_ERROR_MESSAGE) {
        return ApiErrorClass::Repeated529;
    }

    // Emergency capacity off switch
    if msg.contains(CUSTOM_OFF_SWITCH_MESSAGE) {
        return ApiErrorClass::CapacityOffSwitch;
    }

    // HTTP-status-specific checks
    if let Some(status) = error.status() {
        // Rate limiting (429)
        if status == 429 {
            return ApiErrorClass::RateLimit;
        }

        // Server overload (529 or overloaded_error in body)
        if status == 529 || msg.contains("\"type\":\"overloaded_error\"") {
            return ApiErrorClass::ServerOverload;
        }

        // Image size (400 + "image exceeds" + "maximum")
        if status == 400 && msg.contains("image exceeds") && msg.contains("maximum") {
            return ApiErrorClass::ImageTooLarge;
        }

        // Many-image dimension (400 + "image dimensions exceed" + "many-image")
        if status == 400 && msg.contains("image dimensions exceed") && msg.contains("many-image") {
            return ApiErrorClass::ImageTooLarge;
        }

        // Tool use mismatch (400)
        if status == 400
            && msg.contains(
                "`tool_use` ids were found without `tool_result` blocks immediately after",
            )
        {
            return ApiErrorClass::ToolUseMismatch;
        }

        // Unexpected tool_result (400)
        if status == 400 && msg.contains("unexpected `tool_use_id` found in `tool_result`") {
            return ApiErrorClass::UnexpectedToolResult;
        }

        // Duplicate tool_use ID (400)
        if status == 400 && msg.contains("`tool_use` ids must be unique") {
            return ApiErrorClass::DuplicateToolUseId;
        }

        // Invalid model (400)
        if status == 400 && msg_lower.contains("invalid model name") {
            return ApiErrorClass::InvalidModel;
        }

        // OAuth token revoked (403)
        if status == 403 && msg.contains("OAuth token has been revoked") {
            return ApiErrorClass::TokenRevoked;
        }

        // OAuth org not allowed (401/403)
        if (status == 401 || status == 403)
            && msg.contains("OAuth authentication is currently not allowed for this organization")
        {
            return ApiErrorClass::OauthOrgNotAllowed;
        }

        // Generic auth (401/403)
        if status == 401 || status == 403 {
            return ApiErrorClass::AuthError;
        }

        // Status-code fallbacks
        if status >= 500 {
            return ApiErrorClass::ServerError;
        }
        if status >= 400 {
            return ApiErrorClass::ClientError;
        }
    }

    // Prompt too long (may come from Error, not APIError)
    if msg_lower.contains(&PROMPT_TOO_LONG_ERROR_MESSAGE.to_lowercase()) {
        return ApiErrorClass::PromptTooLong;
    }

    // PDF page limit
    if Regex::new(r"maximum of \d+ PDF pages")
        .unwrap()
        .is_match(msg)
    {
        return ApiErrorClass::PdfTooLarge;
    }

    // PDF password protected
    if msg.contains("The PDF specified is password protected") {
        return ApiErrorClass::PdfPasswordProtected;
    }

    // Credit/billing
    if msg_lower.contains(&CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE.to_lowercase()) {
        return ApiErrorClass::CreditBalanceLow;
    }

    // Authentication (x-api-key mention)
    if msg_lower.contains("x-api-key") {
        return ApiErrorClass::InvalidApiKey;
    }

    // Bedrock model access
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_USE_BEDROCK").as_deref(),
    ) && msg_lower.contains("model id")
    {
        return ApiErrorClass::BedrockModelAccess;
    }

    // Connection errors
    if let ApiErrorInfo::Connection { details, .. } = error {
        if details.as_ref().map_or(false, |d| d.is_ssl_error) {
            return ApiErrorClass::SslCertError;
        }
        return ApiErrorClass::ConnectionError;
    }

    ApiErrorClass::Unknown
}

// ---------------------------------------------------------------------------
// categorizeRetryableAPIError
// ---------------------------------------------------------------------------

/// Maps HTTP status to retry category for SDK consumers.
///
/// Maps to: CC services/api/errors.ts:1163-1182
pub fn categorize_retryable_api_error(
    status: Option<u16>,
    message: &str,
) -> SdkAssistantMessageError {
    match status {
        Some(529) => SdkAssistantMessageError::RateLimit,
        Some(s) if message.contains("\"type\":\"overloaded_error\"") && s == 529 => {
            SdkAssistantMessageError::RateLimit
        }
        Some(429) => SdkAssistantMessageError::RateLimit,
        Some(401) | Some(403) => SdkAssistantMessageError::AuthenticationFailed,
        Some(s) if s >= 408 => SdkAssistantMessageError::ServerError,
        _ => SdkAssistantMessageError::Unknown,
    }
}

// ---------------------------------------------------------------------------
// getAssistantMessageFromError
// ---------------------------------------------------------------------------

/// Core error-to-message converter. Takes a provider-agnostic `ApiErrorInfo`
/// and produces a user-facing `ApiAssistantMessage` with appropriate content
/// and error classification.
///
/// The original CC function is a single 500+ line if/else chain. This Rust
/// port preserves the same match order and semantics, decomposed into
/// sequential checks with early returns.
///
/// Analytics calls (`logEvent`, `logToolUseToolResultMismatch`) are omitted,
/// and with them CC's `options` parameter, which only feeds the latter.
///
/// CC tests `error instanceof Error` on the content branches and `instanceof
/// APIError` (plus a status) on the HTTP ones. Every [`ApiErrorInfo`] is an
/// `Error`, and only [`ApiErrorInfo::Http`] carries a status, so the message
/// checks read every variant and the status checks fail for the rest — the
/// same split. CC's last return, for a thrown non-`Error` value, has no Rust
/// counterpart.
///
/// Maps to: CC services/api/errors.ts:425-934
pub fn get_assistant_message_from_error(error: &ApiErrorInfo, model: &str) -> ApiAssistantMessage {
    let msg = error.message();
    let msg_lower = msg.to_lowercase();

    // --- Timeout errors (SDK timeout or connection error containing "timeout") ---
    match error {
        ApiErrorInfo::ConnectionTimeout { .. } => {
            return create_assistant_api_error_message(
                API_TIMEOUT_ERROR_MESSAGE,
                Some(SdkAssistantMessageError::Unknown),
                None,
            );
        }
        ApiErrorInfo::Connection { message, .. } if message.to_lowercase().contains("timeout") => {
            return create_assistant_api_error_message(
                API_TIMEOUT_ERROR_MESSAGE,
                Some(SdkAssistantMessageError::Unknown),
                None,
            );
        }
        _ => {}
    }

    // --- Image size/resize errors (thrown before API call during validation) ---
    if let ApiErrorInfo::Image(_) = error {
        return create_assistant_api_error_message(get_image_too_large_error_message(), None, None);
    }

    // --- Emergency capacity off switch for Opus PAYG ---
    if msg.contains(CUSTOM_OFF_SWITCH_MESSAGE) {
        return create_assistant_api_error_message(
            CUSTOM_OFF_SWITCH_MESSAGE,
            Some(SdkAssistantMessageError::RateLimit),
            None,
        );
    }

    // --- 429 Rate limit ---
    // CC gates the whole block, quota headers and plain 429s alike; a 429
    // outside it falls through to the branches below like any other error.
    if error.status() == Some(429)
        && crate::services::rate_limit_mocking::should_process_rate_limits(
            crate::utils::auth::is_claude_ai_subscriber(),
        )
    {
        // `error.headers?.get?.(…)` values are tested for truthiness.
        let has_unified_headers = [
            "anthropic-ratelimit-unified-representative-claim",
            "anthropic-ratelimit-unified-overage-status",
        ]
        .iter()
        .any(|name| error.header(name).is_some_and(|value| !value.is_empty()));
        if has_unified_headers {
            let config = crate::utils::config::load_global_config();
            let limits = crate::services::claude_ai_limits::limits_from_error_headers(
                error.headers().expect("HTTP 429 carries a header map"),
            );
            let context =
                crate::services::rate_limit_messages::RateLimitUiContext::from_global_config(
                    &config,
                );
            let content = crate::services::rate_limit_messages::get_rate_limit_error_message(
                &limits, &context,
            )
            .unwrap_or_else(|| crate::utils::messages::NO_RESPONSE_REQUESTED.to_string());
            return create_assistant_api_error_message(
                &content,
                Some(SdkAssistantMessageError::RateLimit),
                None,
            );
        }

        // Check for "Extra usage is required for long context"
        if msg.contains("Extra usage is required for long context") {
            let hint = if get_is_non_interactive_session() {
                "enable extra usage at claude.ai/settings/usage, or use --model to switch to standard context"
            } else {
                "run /extra-usage to enable, or /model to switch to standard context"
            };
            return create_assistant_api_error_message(
                &format!(
                    "{API_ERROR_MESSAGE_PREFIX}: Extra usage is required for 1M context \u{00b7} {hint}"
                ),
                Some(SdkAssistantMessageError::RateLimit),
                None,
            );
        }

        // `error.message.replace(/^429\s+/, '')`, then the body's inner
        // `"message"`; an empty capture falls back to `stripped` (`||`).
        let stripped = Regex::new(r"^429\s+").unwrap().replace(msg, "");
        let inner_message = Regex::new(r#""message"\s*:\s*"([^"]*)""#)
            .unwrap()
            .captures(&stripped)
            .and_then(|captures| captures.get(1))
            .map(|inner| inner.as_str())
            .filter(|inner| !inner.is_empty());
        let detail = inner_message.unwrap_or(&stripped);
        let detail = if detail.is_empty() {
            "this may be a temporary capacity issue \u{2014} check status.anthropic.com"
        } else {
            detail
        };
        return create_assistant_api_error_message(
            &format!("{API_ERROR_MESSAGE_PREFIX}: Request rejected (429) \u{00b7} {detail}"),
            Some(SdkAssistantMessageError::RateLimit),
            None,
        );
    }

    // --- Prompt too long (Vertex 413, direct API 400) ---
    if msg_lower.contains("prompt is too long") {
        return create_assistant_api_error_message(
            PROMPT_TOO_LONG_ERROR_MESSAGE,
            Some(SdkAssistantMessageError::InvalidRequest),
            Some(msg.to_string()),
        );
    }

    // --- PDF page limit ---
    if Regex::new(r"maximum of \d+ PDF pages")
        .unwrap()
        .is_match(msg)
    {
        return create_assistant_api_error_message(
            &get_pdf_too_large_error_message(),
            Some(SdkAssistantMessageError::InvalidRequest),
            Some(msg.to_string()),
        );
    }

    // --- Password-protected PDF ---
    if msg.contains("The PDF specified is password protected") {
        return create_assistant_api_error_message(
            get_pdf_password_protected_error_message(),
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Invalid PDF ---
    if msg.contains("The PDF specified was not valid") {
        return create_assistant_api_error_message(
            get_pdf_invalid_error_message(),
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Image size errors (400 + "image exceeds" + "maximum") ---
    if error.status() == Some(400) && msg.contains("image exceeds") && msg.contains("maximum") {
        return create_assistant_api_error_message(
            get_image_too_large_error_message(),
            None,
            Some(msg.to_string()),
        );
    }

    // --- Many-image dimension errors ---
    if error.status() == Some(400)
        && msg.contains("image dimensions exceed")
        && msg.contains("many-image")
    {
        let content = if get_is_non_interactive_session() {
            "An image in the conversation exceeds the dimension limit for many-image requests (2000px). Start a new session with fewer images."
        } else {
            "An image in the conversation exceeds the dimension limit for many-image requests (2000px). Run /compact to remove old images from context, or start a new session."
        };
        return create_assistant_api_error_message(
            content,
            Some(SdkAssistantMessageError::InvalidRequest),
            Some(msg.to_string()),
        );
    }

    // --- AFK mode beta header rejection (plan does not include auto mode) ---
    // CC's `AFK_MODE_BETA_HEADER &&` guard is the feature switch here; see
    // the constant's doc.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TranscriptClassifier,
    ) && error.status() == Some(400)
        && msg.contains(crate::constants::betas::AFK_MODE_BETA_HEADER)
        && msg.contains("anthropic-beta")
    {
        return create_assistant_api_error_message(
            "Auto mode is unavailable for your plan",
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Request too large (413) ---
    if error.status() == Some(413) {
        return create_assistant_api_error_message(
            &get_request_too_large_error_message(),
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- tool_use/tool_result mismatch (400) ---
    if error.status() == Some(400)
        && msg.contains("`tool_use` ids were found without `tool_result` blocks immediately after")
    {
        // Analytics logging omitted (logToolUseToolResultMismatch)
        if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Api,
        ) {
            let base_message = format!(
                "API Error: 400 {msg}\n\nRun /share and post the JSON file to {FEEDBACK_CHANNEL}."
            );
            let rewind_instruction = if get_is_non_interactive_session() {
                ""
            } else {
                " Then, use /rewind to recover the conversation."
            };
            return create_assistant_api_error_message(
                &format!("{base_message}{rewind_instruction}"),
                Some(SdkAssistantMessageError::InvalidRequest),
                None,
            );
        }
        let base_message = "API Error: 400 due to tool use concurrency issues.";
        let rewind_instruction = if get_is_non_interactive_session() {
            ""
        } else {
            " Run /rewind to recover the conversation."
        };
        return create_assistant_api_error_message(
            &format!("{base_message}{rewind_instruction}"),
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Unexpected tool_result (400) ---
    // Analytics event omitted (tengu_unexpected_tool_result)

    // --- Duplicate tool_use IDs (400, CC-1212) ---
    if error.status() == Some(400) && msg.contains("`tool_use` ids must be unique") {
        // Analytics event omitted (tengu_duplicate_tool_use_id)
        let rewind_instruction = if get_is_non_interactive_session() {
            ""
        } else {
            " Run /rewind to recover the conversation."
        };
        return create_assistant_api_error_message(
            &format!(
                "API Error: 400 duplicate tool_use ID in conversation history.{rewind_instruction}"
            ),
            Some(SdkAssistantMessageError::InvalidRequest),
            Some(msg.to_string()),
        );
    }

    // --- Invalid model name for subscription users trying Opus ---
    if crate::utils::auth::is_claude_ai_subscriber()
        && error.status() == Some(400)
        && msg_lower.contains("invalid model name")
        && (crate::utils::model::model::is_non_custom_opus_model(model) || model == "opus")
    {
        return create_assistant_api_error_message(
            "Claude Opus is not available with the Claude Pro plan. If you have updated your subscription plan recently, run /logout and /login for the plan to take effect.",
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Invalid model name for internal users ---
    // The internal default may be a custom model an org has not been gated
    // into. Neither branch matching falls through to the generic message.
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Api,
    ) && crate::utils::process_env::var("ANTHROPIC_MODEL")
        .truthy()
        .is_none()
        && msg_lower.contains("invalid model name")
    {
        let org_id = crate::utils::auth::get_oauth_account_info()
            .and_then(|account| account.organization_uuid)
            .filter(|org_id| !org_id.is_empty());
        let base_msg = format!(
            "[ANT-ONLY] Your org isn't gated into the `{model}` model. Either run `claude` with `ANTHROPIC_MODEL={}`",
            crate::utils::model::model::get_default_main_loop_model_setting()
        );
        let content = match org_id {
            Some(org_id) => format!(
                "{base_msg} or share your orgId ({org_id}) in {FEEDBACK_CHANNEL} for help getting access."
            ),
            None => {
                format!("{base_msg} or reach out in {FEEDBACK_CHANNEL} for help getting access.")
            }
        };
        return create_assistant_api_error_message(
            &content,
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Credit balance too low ---
    if msg.contains("Your credit balance is too low") {
        return create_assistant_api_error_message(
            CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE,
            Some(SdkAssistantMessageError::BillingError),
            None,
        );
    }

    // --- Organization disabled (400) ---
    // Only the env-var case: an apiKeyHelper or /login-managed key means the
    // active auth's org is genuinely disabled, so it falls through. The
    // source alone conflates the env var with FD-passed keys, and CCR keeps
    // OAuth active despite the env var, hence all three guards.
    if error.status() == Some(400) && msg_lower.contains("organization has been disabled") {
        if api_key_source() == crate::utils::auth::ApiKeySource::AnthropicApiKey
            && crate::utils::process_env::var("ANTHROPIC_API_KEY")
                .truthy()
                .is_some()
            && !crate::utils::auth::is_claude_ai_subscriber()
        {
            let has_stored_oauth = crate::utils::auth::get_claude_ai_oauth_tokens().is_some();
            // `invalid_request`, not `authentication_failed`: login cannot fix
            // a configured env var that keeps overriding OAuth.
            return create_assistant_api_error_message(
                if has_stored_oauth {
                    ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH
                } else {
                    ORG_DISABLED_ERROR_MESSAGE_ENV_KEY
                },
                Some(SdkAssistantMessageError::InvalidRequest),
                None,
            );
        }
    }

    // --- x-api-key authentication errors ---
    if msg_lower.contains("x-api-key") {
        if is_ccr_mode() {
            return create_assistant_api_error_message(
                CCR_AUTH_ERROR_MESSAGE,
                Some(SdkAssistantMessageError::AuthenticationFailed),
                None,
            );
        }
        let is_external_source = matches!(
            api_key_source(),
            crate::utils::auth::ApiKeySource::AnthropicApiKey
                | crate::utils::auth::ApiKeySource::ApiKeyHelper
        );
        return create_assistant_api_error_message(
            if is_external_source {
                INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL
            } else {
                INVALID_API_KEY_ERROR_MESSAGE
            },
            Some(SdkAssistantMessageError::AuthenticationFailed),
            None,
        );
    }

    // --- OAuth token revoked (403) ---
    if error.status() == Some(403) && msg.contains("OAuth token has been revoked") {
        return create_assistant_api_error_message(
            get_token_revoked_error_message(),
            Some(SdkAssistantMessageError::AuthenticationFailed),
            None,
        );
    }

    // --- OAuth org not allowed (401/403) ---
    if matches!(error.status(), Some(401) | Some(403))
        && msg.contains("OAuth authentication is currently not allowed for this organization")
    {
        return create_assistant_api_error_message(
            get_oauth_org_not_allowed_error_message(),
            Some(SdkAssistantMessageError::AuthenticationFailed),
            None,
        );
    }

    // --- Generic 401/403 ---
    if matches!(error.status(), Some(401) | Some(403)) {
        if is_ccr_mode() {
            return create_assistant_api_error_message(
                CCR_AUTH_ERROR_MESSAGE,
                Some(SdkAssistantMessageError::AuthenticationFailed),
                None,
            );
        }
        let content = if get_is_non_interactive_session() {
            format!("Failed to authenticate. {API_ERROR_MESSAGE_PREFIX}: {msg}")
        } else {
            format!("Please run /login \u{00b7} {API_ERROR_MESSAGE_PREFIX}: {msg}")
        };
        return create_assistant_api_error_message(
            &content,
            Some(SdkAssistantMessageError::AuthenticationFailed),
            None,
        );
    }

    // --- Bedrock model ID errors ---
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_USE_BEDROCK").as_deref(),
    ) && msg_lower.contains("model id")
    {
        let switch_cmd = if get_is_non_interactive_session() {
            "--model"
        } else {
            "/model"
        };
        let content = match get_3p_model_fallback_suggestion(model) {
            Some(fallback_suggestion) => format!(
                "{API_ERROR_MESSAGE_PREFIX} ({model}): {msg}. Try {switch_cmd} to switch to {fallback_suggestion}."
            ),
            None => format!(
                "{API_ERROR_MESSAGE_PREFIX} ({model}): {msg}. Run {switch_cmd} to pick a different model."
            ),
        };
        return create_assistant_api_error_message(
            &content,
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- 404 Not Found (model doesn't exist or isn't available) ---
    if error.status() == Some(404) {
        let switch_cmd = if get_is_non_interactive_session() {
            "--model"
        } else {
            "/model"
        };
        let content = match get_3p_model_fallback_suggestion(model) {
            Some(fallback_suggestion) => format!(
                "The model {model} is not available on your {} deployment. Try {switch_cmd} to switch to {fallback_suggestion}, or ask your admin to enable this model.",
                crate::utils::model::providers::get_api_provider().as_str()
            ),
            None => format!(
                "There's an issue with the selected model ({model}). It may not exist or you may not have access to it. Run {switch_cmd} to pick a different model."
            ),
        };
        return create_assistant_api_error_message(
            &content,
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
    }

    // --- Connection errors (non-timeout) ---
    if let ApiErrorInfo::Connection { .. } = error {
        return create_assistant_api_error_message(
            &format!(
                "{API_ERROR_MESSAGE_PREFIX}: {}",
                crate::services::api::error_utils::format_api_error(error)
            ),
            Some(SdkAssistantMessageError::Unknown),
            None,
        );
    }

    create_assistant_api_error_message(
        &format!("{API_ERROR_MESSAGE_PREFIX}: {msg}"),
        Some(SdkAssistantMessageError::Unknown),
        None,
    )
}

/// `getAnthropicApiKeyWithSource().source`, the only part the org-disabled
/// and x-api-key branches read. The default call only reads the apiKeyHelper
/// cache (`auth.ts:320-336`).
fn api_key_source() -> crate::utils::auth::ApiKeySource {
    crate::utils::auth::get_anthropic_api_key_with_source(
        crate::utils::auth::GetAnthropicApiKeyOptions::default(),
    )
    .source
}

/// For 3P users, suggest a fallback model when the selected model is
/// unavailable.
///
/// Maps to: CC services/api/errors.ts:940-959
fn get_3p_model_fallback_suggestion(model: &str) -> Option<String> {
    if crate::utils::model::providers::get_api_provider()
        == crate::utils::model::providers::ApiProvider::FirstParty
    {
        return None;
    }
    let m = model.to_lowercase();
    if m.contains("opus-4-6") || m.contains("opus_4_6") {
        return Some(crate::utils::model::model_strings::get_model_strings().opus41);
    }
    if m.contains("sonnet-4-6") || m.contains("sonnet_4_6") {
        return Some(crate::utils::model::model_strings::get_model_strings().sonnet45);
    }
    if m.contains("sonnet-4-5") || m.contains("sonnet_4_5") {
        return Some(crate::utils::model::model_strings::get_model_strings().sonnet40);
    }
    None
}

// ---------------------------------------------------------------------------
// getErrorMessageIfRefusal
// ---------------------------------------------------------------------------

/// Checks if the stop reason is `refusal` and returns an appropriate error
/// message. Analytics event (`tengu_refusal_api_response`) is omitted.
///
/// Maps to: CC services/api/errors.ts:1184-1207
pub fn get_error_message_if_refusal(
    stop_reason: Option<ApiStopReason>,
    model: &str,
) -> Option<ApiAssistantMessage> {
    if stop_reason != Some(ApiStopReason::Refusal) {
        return None;
    }

    let base_message = if get_is_non_interactive_session() {
        format!(
            "{API_ERROR_MESSAGE_PREFIX}: Claude Code is unable to respond to this request, which appears to violate our Usage Policy (https://www.anthropic.com/legal/aup). Try rephrasing the request or attempting a different approach."
        )
    } else {
        format!(
            "{API_ERROR_MESSAGE_PREFIX}: Claude Code is unable to respond to this request, which appears to violate our Usage Policy (https://www.anthropic.com/legal/aup). Please double press esc to edit your last message or start a new session for Claude Code to assist with a different task."
        )
    };

    let model_suggestion = if model != "claude-sonnet-4-20250514" {
        " If you are seeing this refusal repeatedly, try running /model claude-sonnet-4-20250514 to switch models."
    } else {
        ""
    };

    Some(create_assistant_api_error_message(
        &format!("{base_message}{model_suggestion}"),
        Some(SdkAssistantMessageError::InvalidRequest),
        None,
    ))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, TEST_ENV_LOCK, audience_tests};
    use std::collections::HashMap;

    #[test]
    fn starts_with_api_error_prefix_matches_both_forms() {
        assert!(starts_with_api_error_prefix("API Error: something"));
        assert!(starts_with_api_error_prefix(
            "Please run /login \u{00b7} API Error: auth failed"
        ));
        assert!(!starts_with_api_error_prefix("Some other error"));
    }

    #[test]
    fn parse_prompt_too_long_token_counts_extracts_numbers() {
        let (actual, limit) = parse_prompt_too_long_token_counts(
            "prompt is too long: 137500 tokens > 135000 maximum",
        );
        assert_eq!(actual, Some(137500));
        assert_eq!(limit, Some(135000));
    }

    #[test]
    fn parse_prompt_too_long_token_counts_case_insensitive() {
        let (actual, limit) =
            parse_prompt_too_long_token_counts("Prompt Is Too Long: 200000 token > 180000");
        assert_eq!(actual, Some(200000));
        assert_eq!(limit, Some(180000));
    }

    #[test]
    fn parse_prompt_too_long_token_counts_returns_none_on_mismatch() {
        let (actual, limit) = parse_prompt_too_long_token_counts("some unrelated error message");
        assert_eq!(actual, None);
        assert_eq!(limit, None);
    }

    #[test]
    fn is_prompt_too_long_message_checks_content() {
        let msg = create_assistant_api_error_message(
            PROMPT_TOO_LONG_ERROR_MESSAGE,
            Some(SdkAssistantMessageError::InvalidRequest),
            None,
        );
        assert!(is_prompt_too_long_message(&msg));
    }

    #[test]
    fn is_prompt_too_long_message_false_for_non_error() {
        let msg = ApiAssistantMessage {
            is_api_error_message: false,
            content: vec![ApiAssistantContentBlock {
                block_type: "text".to_string(),
                text: PROMPT_TOO_LONG_ERROR_MESSAGE.to_string(),
            }],
            error_details: None,
            error: None,
        };
        assert!(!is_prompt_too_long_message(&msg));
    }

    #[test]
    fn get_prompt_too_long_token_gap_computes_difference() {
        let msg = ApiAssistantMessage {
            is_api_error_message: true,
            content: vec![ApiAssistantContentBlock {
                block_type: "text".to_string(),
                text: PROMPT_TOO_LONG_ERROR_MESSAGE.to_string(),
            }],
            error_details: Some("prompt is too long: 137500 tokens > 135000 maximum".to_string()),
            error: Some(SdkAssistantMessageError::InvalidRequest),
        };
        assert_eq!(get_prompt_too_long_token_gap(&msg), Some(2500));
    }

    #[test]
    fn get_prompt_too_long_token_gap_none_when_under_limit() {
        let msg = ApiAssistantMessage {
            is_api_error_message: true,
            content: vec![ApiAssistantContentBlock {
                block_type: "text".to_string(),
                text: PROMPT_TOO_LONG_ERROR_MESSAGE.to_string(),
            }],
            error_details: Some("prompt is too long: 100000 tokens > 135000 maximum".to_string()),
            error: Some(SdkAssistantMessageError::InvalidRequest),
        };
        assert_eq!(get_prompt_too_long_token_gap(&msg), None);
    }

    #[test]
    fn is_media_size_error_detects_image_exceeds() {
        assert!(is_media_size_error(
            "image exceeds 5 MB maximum: 5316852 bytes"
        ));
    }

    #[test]
    fn is_media_size_error_detects_many_image() {
        assert!(is_media_size_error(
            "image dimensions exceed the limit for many-image requests"
        ));
    }

    #[test]
    fn is_media_size_error_detects_pdf_pages() {
        assert!(is_media_size_error("maximum of 100 PDF pages allowed"));
    }

    #[test]
    fn is_media_size_error_false_for_unrelated() {
        assert!(!is_media_size_error("some random error"));
    }

    #[test]
    fn is_valid_api_message_checks_shape() {
        let valid = serde_json::json!({
            "content": [{"type": "text", "text": "hello"}],
            "model": "claude-sonnet-4-20250514",
            "usage": {"input_tokens": 10, "output_tokens": 5}
        });
        assert!(is_valid_api_message(&valid));

        let missing_content = serde_json::json!({
            "model": "claude-sonnet-4-20250514",
            "usage": {}
        });
        assert!(!is_valid_api_message(&missing_content));
    }

    #[test]
    fn extract_unknown_error_format_finds_bedrock_type() {
        let val = serde_json::json!({
            "Output": {"__type": "UnauthorizedException"},
            "Version": "1.0"
        });
        assert_eq!(
            extract_unknown_error_format(&val),
            Some("UnauthorizedException".to_string())
        );
    }

    #[test]
    fn extract_unknown_error_format_returns_none_for_normal() {
        let val = serde_json::json!({"content": []});
        assert_eq!(extract_unknown_error_format(&val), None);
    }

    #[test]
    fn classify_api_error_timeout() {
        let err = ApiErrorInfo::ConnectionTimeout {
            message: "timed out".to_string(),
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::ApiTimeout);
    }

    #[test]
    fn classify_api_error_connection_timeout_in_message() {
        let err = ApiErrorInfo::Connection {
            message: "Connection timeout after 30s".to_string(),
            details: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::ApiTimeout);
    }

    #[test]
    fn classify_api_error_rate_limit() {
        let err = ApiErrorInfo::Http {
            status: 429,
            message: "rate limited".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::RateLimit);
    }

    #[test]
    fn classify_api_error_server_overload_529() {
        let err = ApiErrorInfo::Http {
            status: 529,
            message: "overloaded".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::ServerOverload);
    }

    #[test]
    fn classify_api_error_prompt_too_long() {
        let err = ApiErrorInfo::Other("prompt is too long: 100k tokens".to_string());
        assert_eq!(classify_api_error(&err), ApiErrorClass::PromptTooLong);
    }

    #[test]
    fn classify_api_error_invalid_model() {
        let err = ApiErrorInfo::Http {
            status: 400,
            message: "Invalid model name: claude-opus-99".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::InvalidModel);
    }

    #[test]
    fn classify_api_error_auth_401() {
        let err = ApiErrorInfo::Http {
            status: 401,
            message: "unauthorized".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::AuthError);
    }

    #[test]
    fn classify_api_error_server_error_500() {
        let err = ApiErrorInfo::Http {
            status: 500,
            message: "internal server error".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::ServerError);
    }

    #[test]
    fn classify_api_error_connection() {
        let err = ApiErrorInfo::Connection {
            message: "connection refused".to_string(),
            details: None,
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::ConnectionError);
    }

    #[test]
    fn classify_api_error_ssl() {
        let err = ApiErrorInfo::Connection {
            message: "ssl error".to_string(),
            details: Some(ConnectionErrorDetails {
                code: "ERR_SSL_WRONG_VERSION_NUMBER".to_string(),
                message: "ssl handshake failed".to_string(),
                is_ssl_error: true,
            }),
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::SslCertError);
    }

    #[test]
    fn classify_api_error_aborted() {
        let err = ApiErrorInfo::Aborted {
            message: "Request was aborted.".to_string(),
        };
        assert_eq!(classify_api_error(&err), ApiErrorClass::Aborted);
    }

    #[test]
    fn categorize_retryable_rate_limit() {
        assert_eq!(
            categorize_retryable_api_error(Some(429), "rate limited"),
            SdkAssistantMessageError::RateLimit
        );
        assert_eq!(
            categorize_retryable_api_error(Some(529), "overloaded"),
            SdkAssistantMessageError::RateLimit
        );
    }

    #[test]
    fn categorize_retryable_auth() {
        assert_eq!(
            categorize_retryable_api_error(Some(401), "unauthorized"),
            SdkAssistantMessageError::AuthenticationFailed
        );
        assert_eq!(
            categorize_retryable_api_error(Some(403), "forbidden"),
            SdkAssistantMessageError::AuthenticationFailed
        );
    }

    #[test]
    fn categorize_retryable_server_error() {
        assert_eq!(
            categorize_retryable_api_error(Some(500), "internal"),
            SdkAssistantMessageError::ServerError
        );
    }

    #[test]
    fn categorize_retryable_unknown() {
        assert_eq!(
            categorize_retryable_api_error(Some(400), "bad request"),
            SdkAssistantMessageError::Unknown
        );
    }

    #[test]
    fn get_assistant_message_from_error_timeout() {
        let err = ApiErrorInfo::ConnectionTimeout {
            message: "timed out".to_string(),
        };
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-20250514");
        assert!(msg.is_api_error_message);
        assert_eq!(msg.content[0].text, API_TIMEOUT_ERROR_MESSAGE);
    }

    #[test]
    fn get_assistant_message_from_error_prompt_too_long() {
        let err =
            ApiErrorInfo::Other("prompt is too long: 137500 tokens > 135000 maximum".to_string());
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-20250514");
        assert!(msg.is_api_error_message);
        assert_eq!(msg.content[0].text, PROMPT_TOO_LONG_ERROR_MESSAGE);
        assert!(msg.error_details.is_some());
    }

    fn http(status: u16, message: &str) -> ApiErrorInfo {
        ApiErrorInfo::Http {
            status,
            message: message.to_string(),
            headers: HashMap::new(),
            body: None,
        }
    }

    fn text(msg: &ApiAssistantMessage) -> &str {
        &msg.content[0].text
    }

    fn switch_cmd() -> &'static str {
        if get_is_non_interactive_session() {
            "--model"
        } else {
            "/model"
        }
    }

    /// The logged-out pay-as-you-go state, established rather than inherited
    /// (the recipes' config home carries a mock subscriber): no stored
    /// credentials, no key or OAuth variables, first-party provider.
    fn signed_out_env() -> (
        crate::utils::test_env::IsolatedModelOptions,
        Vec<crate::utils::test_env::EnvVarGuard>,
    ) {
        use crate::utils::test_env::EnvVarGuard;
        (
            crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({})),
            vec![
                EnvVarGuard::unset("ANTHROPIC_API_KEY"),
                EnvVarGuard::unset("ANTHROPIC_AUTH_TOKEN"),
                EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
                EnvVarGuard::unset("CLAUDE_CODE_REMOTE"),
                EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT"),
                EnvVarGuard::unset("CI"),
            ],
        )
    }

    /// CC `errors.ts:465-469` gates the whole 429 block on
    /// `shouldProcessRateLimits(isClaudeAISubscriber())`; outside it a 429 is
    /// any other error.
    #[test]
    fn a_429_outside_the_rate_limit_gate_falls_through_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = signed_out_env();
        let raw =
            r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
        let msg = get_assistant_message_from_error(&http(429, raw), "claude-sonnet-4-6");
        assert_eq!(text(&msg), format!("API Error: {raw}"));
        assert_eq!(msg.error, Some(SdkAssistantMessageError::Unknown));
    }

    /// CC `errors.ts:549-558`: `replace(/^429\s+/, '')`, the inner
    /// `"message"`, and `||` fallbacks for an empty capture and an empty rest.
    #[test]
    fn a_subscriber_429_without_quota_headers_reports_what_the_api_said_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = signed_out_env();
        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-errors-test");
        assert!(crate::utils::auth::is_claude_ai_subscriber());

        let inner = get_assistant_message_from_error(
            &http(429, r#"429  {"error":{"message":"capacity"}}"#),
            "claude-sonnet-4-6",
        );
        assert_eq!(
            text(&inner),
            "API Error: Request rejected (429) \u{00b7} capacity"
        );
        assert_eq!(inner.error, Some(SdkAssistantMessageError::RateLimit));

        // Two spaces: `\s+` takes both, a single-space strip would not.
        let empty_capture = get_assistant_message_from_error(
            &http(429, r#"429  {"message":""}"#),
            "claude-sonnet-4-6",
        );
        assert_eq!(
            text(&empty_capture),
            r#"API Error: Request rejected (429) · {"message":""}"#
        );

        let empty = get_assistant_message_from_error(&http(429, "429 "), "claude-sonnet-4-6");
        assert_eq!(
            text(&empty),
            "API Error: Request rejected (429) \u{00b7} this may be a temporary capacity issue \u{2014} check status.anthropic.com"
        );
    }

    #[test]
    fn image_preparation_errors_read_as_too_large_without_a_category_like_official() {
        let msg = get_assistant_message_from_error(
            &ApiErrorInfo::Image("Unable to resize image".to_string()),
            "claude-sonnet-4-6",
        );
        assert_eq!(text(&msg), get_image_too_large_error_message());
        assert_eq!(msg.error, None);
        assert_eq!(msg.error_details, None);
    }

    #[test]
    fn a_rejected_afk_beta_header_reads_as_auto_mode_unavailable_like_official() {
        let msg = get_assistant_message_from_error(
            &http(
                400,
                "400 Unexpected value(s) `afk-mode-2026-01-31` for the `anthropic-beta` header",
            ),
            "claude-sonnet-4-6",
        );
        assert_eq!(text(&msg), "Auto mode is unavailable for your plan");
        assert_eq!(msg.error, Some(SdkAssistantMessageError::InvalidRequest));
    }

    audience_tests!(#[test] fn tool_use_mismatch_copy_follows_the_build_audience_like_official);

    /// CC `errors.ts:666-705`: the internal build shows the raw API text and
    /// the feedback channel.
    fn tool_use_mismatch_copy_follows_the_build_audience_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let raw = "400 messages.3: `tool_use` ids were found without `tool_result` blocks immediately after: toolu_01";
        let msg = get_assistant_message_from_error(&http(400, raw), "claude-sonnet-4-6");
        let rewind = !get_is_non_interactive_session();
        let expected = if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Api,
        ) {
            format!(
                "API Error: 400 {raw}\n\nRun /share and post the JSON file to https://github.com/anthropics/claude-code/issues.{}",
                if rewind {
                    " Then, use /rewind to recover the conversation."
                } else {
                    ""
                }
            )
        } else {
            format!(
                "API Error: 400 due to tool use concurrency issues.{}",
                if rewind {
                    " Run /rewind to recover the conversation."
                } else {
                    ""
                }
            )
        };
        assert_eq!(text(&msg), expected);
        assert_eq!(msg.error, Some(SdkAssistantMessageError::InvalidRequest));
    }

    audience_tests!(#[test] fn invalid_model_name_branches_follow_auth_and_audience_like_official);

    /// CC `errors.ts:735-771`. CC has no generic invalid-model copy: neither
    /// branch matching gets the generic `API Error: …`.
    fn invalid_model_name_branches_follow_auth_and_audience_like_official(
        audience: BuildAudience,
    ) {
        let _audience = AudienceOverrideGuard::set(audience);
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = signed_out_env();
        let raw = "400 invalid model name";
        let internal = crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Api,
        );
        let generic = format!("API Error: {raw}");
        let gated = |model: &str, org: &str| {
            format!(
                "[ANT-ONLY] Your org isn't gated into the `{model}` model. Either run `claude` with `ANTHROPIC_MODEL={}` {org} {FEEDBACK_CHANNEL} for help getting access.",
                crate::utils::model::model::get_default_main_loop_model_setting()
            )
        };
        let not_subscribed = |model: &str| {
            if internal {
                gated(model, "or reach out in")
            } else {
                generic.clone()
            }
        };

        {
            let _model = EnvVarGuard::set("ANTHROPIC_MODEL", "claude-sonnet-4-6");
            let msg = get_assistant_message_from_error(&http(400, raw), "claude-x");
            assert_eq!(text(&msg), generic);
            assert_eq!(msg.error, Some(SdkAssistantMessageError::Unknown));
        }

        let msg = get_assistant_message_from_error(&http(400, raw), "claude-x");
        assert_eq!(text(&msg), not_subscribed("claude-x"));
        if internal {
            assert_eq!(msg.error, Some(SdkAssistantMessageError::InvalidRequest));
            // `getOauthAccountInfo()?.organizationUuid`, truthy.
            let mut config = crate::utils::config::GlobalConfig::default();
            config.oauth_account = Some(
                serde_json::from_value(serde_json::json!({"organizationUuid": "org-errors-test"}))
                    .unwrap(),
            );
            crate::utils::config::set_test_global_config(Some(config));
            let msg = get_assistant_message_from_error(&http(400, raw), "claude-x");
            assert_eq!(
                text(&msg),
                gated("claude-x", "or share your orgId (org-errors-test) in")
            );
            crate::utils::config::set_test_global_config(Some(Default::default()));
        }

        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-errors-test");
        assert!(crate::utils::auth::is_claude_ai_subscriber());
        let strings = crate::utils::model::model_strings::get_model_strings();
        for model in ["opus", strings.opus46.as_str(), strings.opus40.as_str()] {
            let msg = get_assistant_message_from_error(&http(400, raw), model);
            assert_eq!(
                text(&msg),
                "Claude Opus is not available with the Claude Pro plan. If you have updated your subscription plan recently, run /logout and /login for the plan to take effect.",
                "{model}"
            );
        }
        // `isNonCustomOpusModel` is strict equality: `[1m]` and non-Opus
        // models fall through.
        let suffixed = format!("{}[1m]", strings.opus46);
        for model in [suffixed.as_str(), strings.sonnet45.as_str()] {
            let msg = get_assistant_message_from_error(&http(400, raw), model);
            let expected = if internal {
                gated(model, "or reach out in")
            } else {
                generic.clone()
            };
            assert_eq!(text(&msg), expected, "{model}");
        }
    }

    /// CC `errors.ts:781-811`: only an `ANTHROPIC_API_KEY` that is set, on the
    /// wire, and not overridden by a subscription is blamed; any other source
    /// falls through.
    #[test]
    fn org_disabled_blames_only_the_env_key_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (isolated, _env) = signed_out_env();
        let raw = "400 This organization has been disabled.";
        let generic = format!("API Error: {raw}");
        let message = || {
            let msg = get_assistant_message_from_error(&http(400, raw), "claude-sonnet-4-6");
            (text(&msg).to_string(), msg.error)
        };

        assert_eq!(message().0, generic);

        // An apiKeyHelper key is the active auth: nothing dormant to blame.
        isolated.write_settings(r#"{"apiKeyHelper":"echo helper-key"}"#);
        assert_eq!(message().0, generic);
        isolated.write_settings("{}");

        let _ci = EnvVarGuard::set("CI", "1");
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-errors-test");
        assert_eq!(
            message(),
            (
                ORG_DISABLED_ERROR_MESSAGE_ENV_KEY.to_string(),
                Some(SdkAssistantMessageError::InvalidRequest)
            )
        );

        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-errors-test");
        assert_eq!(message().0, ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH);

        // A managed OAuth context keeps the subscription active despite the
        // env key, so `!isClaudeAISubscriber()` fails.
        let _desktop = EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "claude-desktop");
        assert!(crate::utils::auth::is_claude_ai_subscriber());
        assert_eq!(message().0, generic);
    }

    /// CC `errors.ts:813-837`.
    #[test]
    fn an_external_key_rejected_by_x_api_key_says_so_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (isolated, _env) = signed_out_env();
        let raw = "401 invalid x-api-key";
        let message = || {
            let msg = get_assistant_message_from_error(&http(401, raw), "claude-sonnet-4-6");
            assert_eq!(
                msg.error,
                Some(SdkAssistantMessageError::AuthenticationFailed)
            );
            text(&msg).to_string()
        };

        assert_eq!(message(), INVALID_API_KEY_ERROR_MESSAGE);

        isolated.write_settings(r#"{"apiKeyHelper":"echo helper-key"}"#);
        assert_eq!(message(), INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL);
        isolated.write_settings("{}");

        // Outside CI an unapproved env key is not used; CI takes it as is.
        let _ci = EnvVarGuard::set("CI", "1");
        let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-errors-test");
        assert_eq!(message(), INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL);

        let _ccr = EnvVarGuard::set("CLAUDE_CODE_REMOTE", "1");
        assert_eq!(message(), CCR_AUTH_ERROR_MESSAGE);
    }

    /// CC `errors.ts:884-914` + `get3PModelFallbackSuggestion` (`:940-959`).
    #[test]
    fn third_party_model_errors_suggest_the_previous_model_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = signed_out_env();

        let msg = get_assistant_message_from_error(&http(404, "404 not found"), "claude-opus-4-6");
        assert_eq!(
            text(&msg),
            format!(
                "There's an issue with the selected model (claude-opus-4-6). It may not exist or you may not have access to it. Run {} to pick a different model.",
                switch_cmd()
            )
        );

        let _bedrock = EnvVarGuard::set("CLAUDE_CODE_USE_BEDROCK", "1");
        let strings = crate::utils::model::model_strings::get_model_strings();
        let model = "us.anthropic.claude-opus-4-6-v1";
        let msg = get_assistant_message_from_error(&http(404, "404 not found"), model);
        assert_eq!(
            text(&msg),
            format!(
                "The model {model} is not available on your bedrock deployment. Try {} to switch to {}, or ask your admin to enable this model.",
                switch_cmd(),
                strings.opus41
            )
        );

        let raw = "403 You don't have access to the model with the specified model ID.";
        let model = "us.anthropic.claude-sonnet-4-5-v1";
        let msg = get_assistant_message_from_error(&http(403, raw), model);
        // 401/403 come first in CC's chain too.
        assert_eq!(
            msg.error,
            Some(SdkAssistantMessageError::AuthenticationFailed)
        );
        let msg = get_assistant_message_from_error(&ApiErrorInfo::Other(raw.to_string()), model);
        assert_eq!(
            text(&msg),
            format!(
                "API Error ({model}): {raw}. Try {} to switch to {}.",
                switch_cmd(),
                strings.sonnet40
            )
        );
    }

    #[test]
    fn connection_errors_go_through_format_api_error_like_official() {
        let msg = get_assistant_message_from_error(
            &ApiErrorInfo::Connection {
                message: "Connection error.".to_string(),
                details: None,
            },
            "claude-sonnet-4-6",
        );
        assert_eq!(
            text(&msg),
            "API Error: Unable to connect to API. Check your internet connection"
        );
        assert_eq!(msg.error, Some(SdkAssistantMessageError::Unknown));
    }

    /// `${API_ERROR_MESSAGE_PREFIX}: ${error.message}` keeps the separator
    /// for an empty message.
    #[test]
    fn an_empty_error_message_keeps_the_separator_like_official() {
        let msg = get_assistant_message_from_error(
            &ApiErrorInfo::Other(String::new()),
            "claude-sonnet-4-6",
        );
        assert_eq!(text(&msg), "API Error: ");
    }

    #[test]
    fn unified_mock_429_uses_centralized_rate_limit_message() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        crate::services::mock_rate_limits::reset_for_test();
        crate::services::mock_rate_limits::set_mock_rate_limit_scenario(
            crate::services::mock_rate_limits::MockScenario::WeeklyLimitReached,
        );
        let headers = crate::services::mock_rate_limits::get_mock_headers().unwrap();
        let err = ApiErrorInfo::Http {
            status: 429,
            message: "Rate limit exceeded".to_string(),
            headers,
            body: None,
        };
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-6");
        assert!(
            msg.content[0]
                .text
                .starts_with("You've hit your weekly limit · resets ")
        );
        assert_eq!(msg.error, Some(SdkAssistantMessageError::RateLimit));
        crate::services::mock_rate_limits::reset_for_test();
    }

    #[test]
    fn get_assistant_message_from_error_auth_401() {
        let err = ApiErrorInfo::Http {
            status: 401,
            message: "unauthorized".to_string(),
            headers: HashMap::new(),
            body: None,
        };
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-20250514");
        assert!(msg.is_api_error_message);
        assert_eq!(
            msg.error,
            Some(SdkAssistantMessageError::AuthenticationFailed)
        );
    }

    #[test]
    fn get_assistant_message_from_error_credit_balance() {
        let err = ApiErrorInfo::Other("Your credit balance is too low".to_string());
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-20250514");
        assert_eq!(msg.content[0].text, CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE);
        assert_eq!(msg.error, Some(SdkAssistantMessageError::BillingError));
    }

    #[test]
    fn get_assistant_message_from_error_generic_fallback() {
        let err = ApiErrorInfo::Other("something weird happened".to_string());
        let msg = get_assistant_message_from_error(&err, "claude-sonnet-4-20250514");
        assert!(msg.content[0].text.starts_with(API_ERROR_MESSAGE_PREFIX));
        assert_eq!(msg.error, Some(SdkAssistantMessageError::Unknown));
    }

    #[test]
    fn get_error_message_if_refusal_returns_none_for_non_refusal() {
        assert!(get_error_message_if_refusal(Some(ApiStopReason::EndTurn), "m").is_none());
        assert!(get_error_message_if_refusal(None, "m").is_none());
    }

    #[test]
    fn get_error_message_if_refusal_returns_message_for_refusal() {
        let msg =
            get_error_message_if_refusal(Some(ApiStopReason::Refusal), "claude-opus-4-20250514");
        assert!(msg.is_some());
        let msg = msg.unwrap();
        assert!(msg.content[0].text.contains("Usage Policy"));
        // Non-default model should get model suggestion
        assert!(
            msg.content[0]
                .text
                .contains("try running /model claude-sonnet-4-20250514")
        );
    }

    #[test]
    fn get_error_message_if_refusal_no_model_suggestion_for_sonnet() {
        let msg =
            get_error_message_if_refusal(Some(ApiStopReason::Refusal), "claude-sonnet-4-20250514");
        assert!(msg.is_some());
        let msg = msg.unwrap();
        assert!(!msg.content[0].text.contains("try running /model"));
    }

    #[test]
    fn format_file_size_formats_correctly() {
        assert_eq!(format_file_size(512), "512 bytes");
        assert_eq!(format_file_size(1536), "1.5KB");
        assert_eq!(format_file_size(1024), "1KB");
        assert_eq!(format_file_size(20 * 1024 * 1024), "20MB");
    }

    #[test]
    fn sdk_assistant_message_error_round_trips() {
        let variants = [
            (
                SdkAssistantMessageError::AuthenticationFailed,
                "authentication_failed",
            ),
            (SdkAssistantMessageError::BillingError, "billing_error"),
            (SdkAssistantMessageError::RateLimit, "rate_limit"),
            (SdkAssistantMessageError::InvalidRequest, "invalid_request"),
            (SdkAssistantMessageError::ServerError, "server_error"),
            (SdkAssistantMessageError::Unknown, "unknown"),
            (
                SdkAssistantMessageError::MaxOutputTokens,
                "max_output_tokens",
            ),
        ];
        for (variant, expected) in &variants {
            assert_eq!(variant.as_str(), *expected);
        }
    }

    #[test]
    fn api_error_class_as_str_matches_cc() {
        assert_eq!(ApiErrorClass::Aborted.as_str(), "aborted");
        assert_eq!(ApiErrorClass::ApiTimeout.as_str(), "api_timeout");
        assert_eq!(ApiErrorClass::RateLimit.as_str(), "rate_limit");
        assert_eq!(ApiErrorClass::Unknown.as_str(), "unknown");
    }

    #[test]
    fn is_media_size_error_message_checks_error_details() {
        let msg = ApiAssistantMessage {
            is_api_error_message: true,
            content: vec![],
            error_details: Some("image exceeds 5 MB maximum: 5316852 bytes".to_string()),
            error: None,
        };
        assert!(is_media_size_error_message(&msg));

        let msg_no_details = ApiAssistantMessage {
            is_api_error_message: true,
            content: vec![],
            error_details: None,
            error: None,
        };
        assert!(!is_media_size_error_message(&msg_no_details));
    }
}
