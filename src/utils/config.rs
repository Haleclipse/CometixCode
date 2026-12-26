use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn serialize_global_config_env<S>(
    env: &Option<IndexMap<String, String>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match env {
        Some(env) => crate::utils::process_env::serialize_ecmascript_object(env.iter(), serializer),
        None => serializer.serialize_none(),
    }
}

fn deserialize_global_config_env<'de, D>(
    deserializer: D,
) -> Result<Option<IndexMap<String, String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let env = Option::<IndexMap<String, String>>::deserialize(deserializer)?;
    Ok(env.map(|env| {
        crate::utils::process_env::ecmascript_object_entries(env.iter())
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }))
}

pub const DEFAULT_MESSAGE_IDLE_NOTIF_THRESHOLD_MS: u64 = 60_000;
const MAX_CONFIG_BACKUPS: usize = 5;
const MIN_CONFIG_BACKUP_INTERVAL_MS: u128 = 60_000;
const CONFIG_FRESHNESS_POLL_MS: u64 = 5_000;

static GLOBAL_CONFIG_WRITE_COUNT: AtomicU64 = AtomicU64::new(0);
static TRUST_DIALOG_ACCEPTED_CACHE: AtomicBool = AtomicBool::new(false);
static CONFIG_READING_ALLOWED: AtomicBool = AtomicBool::new(false);
static CONFIG_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CONFIG_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static FRESHNESS_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct GlobalConfigCacheEntry {
    path: PathBuf,
    config: GlobalConfig,
    mtime_ms: u128,
}

static GLOBAL_CONFIG_CACHE: LazyLock<RwLock<Option<GlobalConfigCacheEntry>>> =
    LazyLock::new(|| RwLock::new(None));
static LAST_READ_FILE_STATS: LazyLock<RwLock<Option<ConfigFileStats>>> =
    LazyLock::new(|| RwLock::new(None));
/// Bumped under the cache's write lock by every store and clear, so a read of
/// the file can tell whether the cache moved on while it was reading.
static GLOBAL_CONFIG_CACHE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfigFileStats {
    mtime_ms: u128,
    size: u64,
}

pub const GLOBAL_CONFIG_KEYS: &[&str] = &[
    "apiKeyHelper",
    "installMethod",
    "autoUpdates",
    "autoUpdatesProtectedForNative",
    "theme",
    "verbose",
    // Cometix extension keys (user-authorized L2, 2026-07-31; no CC counterpart)
    "expandThinking",
    "expandCollapsedReadSearch",
    "preferredNotifChannel",
    "shiftEnterKeyBindingInstalled",
    "editorMode",
    "hasUsedBackslashReturn",
    "autoCompactEnabled",
    "showTurnDuration",
    "diffTool",
    "env",
    "tipsHistory",
    "todoFeatureEnabled",
    "showExpandedTodos",
    "messageIdleNotifThresholdMs",
    "autoConnectIde",
    "autoInstallIdeExtension",
    "fileCheckpointingEnabled",
    "terminalProgressBarEnabled",
    "showStatusInTerminalTab",
    "taskCompleteNotifEnabled",
    "inputNeededNotifEnabled",
    "agentPushNotifEnabled",
    "respectGitignore",
    "claudeInChromeDefaultEnabled",
    "hasCompletedClaudeInChromeOnboarding",
    "lspRecommendationDisabled",
    "lspRecommendationNeverPlugins",
    "lspRecommendationIgnoredCount",
    "copyFullResponse",
    "copyOnSelect",
    "permissionExplainerEnabled",
    "prStatusFooterEnabled",
    "remoteControlAtStartup",
    "remoteDialogSeen",
];

pub const PROJECT_CONFIG_KEYS: &[&str] = &[
    "allowedTools",
    "hasTrustDialogAccepted",
    "hasCompletedProjectOnboarding",
];

pub fn is_global_config_key(key: &str) -> bool {
    GLOBAL_CONFIG_KEYS.contains(&key)
}

pub fn is_project_config_key(key: &str) -> bool {
    PROJECT_CONFIG_KEYS.contains(&key)
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

pub fn get_config_backup_dir() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("backups")
}

/// Maps to CC `utils/config.ts:1588-1600` `getProjectPathForConfig`, memoized
/// for the process like CC's `memoize` (nothing clears it, so entering a
/// worktree keeps the key): the canonical git root of the original cwd, or
/// the resolved original cwd outside a repository, as a `projects` key.
pub fn get_project_path_for_config() -> String {
    use crate::utils::fs_operations::path::SugarPath;
    static PROJECT_PATH_FOR_CONFIG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROJECT_PATH_FOR_CONFIG
        .get_or_init(|| {
            let original_cwd = crate::bootstrap::state::get_original_cwd();
            let path = match crate::utils::git::find_canonical_git_root(&original_cwd) {
                Some(git_root) => git_root,
                // `resolve(originalCwd)`.
                None => original_cwd
                    .try_absolutize()
                    .map(|path| path.into_owned())
                    .unwrap_or(original_cwd),
            };
            crate::utils::path::normalize_path_for_config_key(&path.to_string_lossy())
        })
        .clone()
}

/// Maps to CC `utils/config.ts#getMemoryPath`.
pub fn get_memory_path(memory_type: &str) -> PathBuf {
    match memory_type {
        "User" | "user" => crate::utils::env_utils::get_claude_config_home_dir().join("CLAUDE.md"),
        "Local" | "local" => crate::bootstrap::state::get_original_cwd().join("CLAUDE.local.md"),
        "Managed" | "managed" => {
            crate::utils::settings::managed_path::get_managed_file_path().join("CLAUDE.md")
        }
        "AutoMem" | "autoMem" | "automem" => crate::memdir::paths::get_auto_mem_entrypoint(),
        "Project" | "project" => crate::bootstrap::state::get_original_cwd().join("CLAUDE.md"),
        // CC `config.ts:1794-1798`: TeamMem's entrypoint under
        // `feature('TEAMMEM')` (on in the production build), else `''`.
        "TeamMem" | "teamMem" | "teammem" => {
            if crate::utils::feature_flags::feature_enabled(
                crate::utils::feature_flags::FeatureFlag::TeamMem,
            ) {
                crate::memdir::team_mem_paths::get_team_mem_entrypoint()
            } else {
                PathBuf::new()
            }
        }
        _ => crate::bootstrap::state::get_original_cwd().join("CLAUDE.md"),
    }
}

pub fn get_managed_claude_rules_dir() -> PathBuf {
    crate::utils::settings::managed_path::get_managed_file_path()
        .join(".claude")
        .join("rules")
}

pub fn get_user_claude_rules_dir() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("rules")
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// Maps to CC `utils/config.ts:500-503`, the `chromeExtension` object.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct ChromeExtension {
    pub paired_device_id: Option<String>,
    pub paired_device_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct AccountInfo {
    pub account_uuid: Option<String>,
    pub email_address: Option<String>,
    pub organization_uuid: Option<String>,
    pub organization_name: Option<String>,
    pub organization_role: Option<String>,
    pub workspace_role: Option<String>,
    pub display_name: Option<String>,
    pub has_extra_usage_enabled: Option<bool>,
    pub billing_type: Option<String>,
    pub account_created_at: Option<String>,
    pub subscription_created_at: Option<String>,
}

impl Default for AccountInfo {
    fn default() -> Self {
        Self {
            account_uuid: None,
            email_address: None,
            organization_uuid: None,
            organization_name: None,
            organization_role: None,
            workspace_role: None,
            display_name: None,
            has_extra_usage_enabled: None,
            billing_type: None,
            account_created_at: None,
            subscription_created_at: None,
        }
    }
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct McpServerConfig {
    /// Maps to: CC `McpServerConfig.type` transport discriminator.
    #[serde(rename = "type")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_type: Option<String>,
    /// Maps to: CC `services/mcp/types.ts:108-113#McpSdkServerConfigSchema.name`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<IndexMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Maps to: CC remote MCP `headers` static auth/header bag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<IndexMap<String, String>>,
    /// Maps to: CC remote MCP `headersHelper` executable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers_helper: Option<String>,
    /// Maps to: CC remote MCP `oauth` config. Kept as raw JSON until the full
    /// OAuth provider/keychain boundary is ported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<serde_json::Value>,
    /// Maps to: CC internal IDE MCP `ideName`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ide_name: Option<String>,
    /// Maps to: CC internal IDE MCP `authToken`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
    /// Maps to: CC `services/mcp/types.ts:69-87` IDE configuration flag.
    /// After `authToken`, as CC's ws-ide schema writes them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ide_running_in_windows: Option<bool>,
    /// Maps to: CC claude.ai proxy MCP connector `id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            server_type: None,
            name: None,
            command: None,
            args: None,
            env: None,
            url: None,
            headers: None,
            headers_helper: None,
            oauth: None,
            ide_name: None,
            ide_running_in_windows: None,
            auth_token: None,
            id: None,
        }
    }
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

// CC's DECLARED shape for this slot is a six-field INLINE subset
// (config.ts:126-133: originalCwd/worktreePath/worktreeName/originalBranch?/
// sessionId/hookBased? — anonymous, CC exports no named type for it), but
// the RUNTIME write is a structural assignment of the whole
// `currentWorktreeSession` (worktree.ts:772-775) — TS does not trim excess
// fields, so the on-disk value carries all eleven WorktreeSession fields.
//
// Why the former six-field `ActiveWorktreeSession` struct was removed
// rather than kept: `save_current_project_config` is read-modify-write, so
// a six-field carrier would DROP the other five fields CC wrote on every
// Rust round-trip through the project config — the trimmed mirror does not
// merely under-declare, it destroys CC's disk state. Only the full
// WorktreeSession shape round-trips losslessly. The declared subset remains
// the contract any future reader may rely on. CC has ZERO readers of this
// slot today (writes at worktree.ts:774, clears at :797 and :863 are the
// entire surface), so having no Rust consumer is itself faithful.

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// `allowedTools` as CC reads it (`utils/config.ts:1615-1620`): a string value
/// is parsed, `safeParseJSON(...) ?? []`. CC repairs only the current project
/// when it reads it; with a typed carrier one such entry anywhere would fail
/// the whole `GlobalConfig` (and a later save would then start from the
/// default), so every project is read this way. Entries `Vec<String>` cannot
/// hold (not strings) are dropped, and anything other than a list reads as
/// empty.
fn deserialize_allowed_tools<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let value = match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => {
            (*crate::utils::json::safe_parse_json(Some(&text), true)).clone()
        }
        value => value,
    };
    Ok(match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| match item {
                serde_json::Value::String(tool) => Some(tool),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct ProjectConfig {
    #[serde(deserialize_with = "deserialize_allowed_tools")]
    pub allowed_tools: Vec<String>,

    // ── MCP ──
    pub mcp_context_uris: Vec<String>,
    /// Keep the source JSON object until the MCP owner applies its schema.
    /// Unknown fields and explicit nulls must survive config caching/saving.
    #[serde(default, deserialize_with = "deserialize_present_value")]
    pub mcp_servers: Option<serde_json::Value>,
    pub enabled_mcpjson_servers: Option<Vec<String>>,
    pub disabled_mcpjson_servers: Option<Vec<String>>,
    pub enable_all_project_mcp_servers: Option<bool>,
    pub disabled_mcp_servers: Option<Vec<String>>,
    pub enabled_mcp_servers: Option<Vec<String>>,

    // CC's keys keep the acronym (`config.ts:80-81`); camelCase would write
    // `lastApiDuration`, which CC never reads.
    #[serde(rename = "lastAPIDuration")]
    pub last_api_duration: Option<f64>,
    #[serde(rename = "lastAPIDurationWithoutRetries")]
    pub last_api_duration_without_retries: Option<f64>,
    pub last_tool_duration: Option<f64>,
    pub last_cost: Option<f64>,
    pub last_duration: Option<f64>,
    pub last_lines_added: Option<u64>,
    pub last_lines_removed: Option<u64>,
    pub last_total_input_tokens: Option<u64>,
    pub last_total_output_tokens: Option<u64>,
    pub last_total_cache_creation_input_tokens: Option<u64>,
    pub last_total_cache_read_input_tokens: Option<u64>,
    pub last_total_web_search_requests: Option<u64>,
    pub last_fps_average: Option<f64>,
    pub last_fps_low_1_pct: Option<f64>,
    pub last_session_id: Option<String>,
    /// A JSON object: its keys keep the order the models were first used.
    pub last_model_usage: Option<indexmap::IndexMap<String, ModelUsageStats>>,
    pub last_session_metrics: Option<HashMap<String, f64>>,

    pub example_files: Option<Vec<String>>,
    pub example_files_generated_at: Option<u64>,

    pub has_trust_dialog_accepted: Option<bool>,
    pub has_completed_project_onboarding: Option<bool>,
    pub project_onboarding_seen_count: u32,
    pub has_claude_md_external_includes_approved: Option<bool>,
    pub has_claude_md_external_includes_warning_shown: Option<bool>,

    // ── Worktree ──
    pub active_worktree_session: Option<crate::utils::worktree::WorktreeSession>,
    pub remote_control_spawn_mode: Option<String>,

    /// Preserve Claude Code project config fields that this Rust port has not
    /// modeled yet. The TypeScript implementation keeps arbitrary object keys
    /// while filtering defaults, so dropping them during serde round-trips would
    /// be a behavioral mismatch.
    #[serde(flatten)]
    pub other_project_fields: HashMap<String, serde_json::Value>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            allowed_tools: Vec::new(),
            mcp_context_uris: Vec::new(),
            mcp_servers: None,
            enabled_mcpjson_servers: None,
            disabled_mcpjson_servers: None,
            enable_all_project_mcp_servers: None,
            disabled_mcp_servers: None,
            enabled_mcp_servers: None,
            last_api_duration: None,
            last_api_duration_without_retries: None,
            last_tool_duration: None,
            last_cost: None,
            last_duration: None,
            last_lines_added: None,
            last_lines_removed: None,
            last_total_input_tokens: None,
            last_total_output_tokens: None,
            last_total_cache_creation_input_tokens: None,
            last_total_cache_read_input_tokens: None,
            last_total_web_search_requests: None,
            last_fps_average: None,
            last_fps_low_1_pct: None,
            last_session_id: None,
            last_model_usage: None,
            last_session_metrics: None,
            example_files: None,
            example_files_generated_at: None,
            has_trust_dialog_accepted: None,
            has_completed_project_onboarding: None,
            project_onboarding_seen_count: 0,
            has_claude_md_external_includes_approved: None,
            has_claude_md_external_includes_warning_shown: None,
            active_worktree_session: None,
            remote_control_spawn_mode: None,
            other_project_fields: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct ModelUsageStats {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub web_search_requests: u64,
    /// `costUSD` (`config.ts:103`), not camelCase's `costUsd`.
    #[serde(rename = "costUSD")]
    pub cost_usd: f64,
}

impl Default for ModelUsageStats {
    fn default() -> Self {
        Self {
            input_tokens: 0,
            output_tokens: 0,
            cache_read_input_tokens: 0,
            cache_creation_input_tokens: 0,
            web_search_requests: 0,
            cost_usd: 0.0,
        }
    }
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct CustomApiKeyResponses {
    pub approved: Option<Vec<String>>,
    pub rejected: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomApiKeyStatus {
    Approved,
    Rejected,
    New,
}

/// Maps to: CC `utils/config.ts:1103-1114` `getCustomApiKeyStatus`.
pub fn get_custom_api_key_status(truncated_api_key: &str) -> CustomApiKeyStatus {
    let config = load_global_config();
    if config
        .custom_api_key_responses
        .as_ref()
        .and_then(|responses| responses.approved.as_ref())
        .is_some_and(|approved| approved.iter().any(|key| key == truncated_api_key))
    {
        return CustomApiKeyStatus::Approved;
    }
    if config
        .custom_api_key_responses
        .as_ref()
        .and_then(|responses| responses.rejected.as_ref())
        .is_some_and(|rejected| rejected.iter().any(|key| key == truncated_api_key))
    {
        return CustomApiKeyStatus::Rejected;
    }
    CustomApiKeyStatus::New
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCodeHintsConfig {
    #[serde(default)]
    pub plugin: Vec<String>,
    pub disabled: Option<bool>,
}

/// Maps to: CC `utils/config.ts:549-551`
/// `cachedExtraUsageDisabledReason?: string | null`.
///
/// All three JavaScript states are load-bearing at
/// `utils/model/check1mAccess.ts:14-20`: an absent key is "no API response has
/// been observed yet" (conservative — treated as not enabled), an explicit
/// `null` is "a response arrived carrying no disabled-reason header", and a
/// string is the header value. `Option<String>` collapses the first two.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CachedExtraUsageDisabledReason {
    /// JavaScript `undefined` — the key is absent from `~/.claude.json`.
    #[default]
    Uncached,
    /// JavaScript `null` — extra usage carries no disabled reason.
    Enabled,
    /// The `anthropic-ratelimit-unified-overage-disabled-reason` header value.
    Disabled(String),
}

impl CachedExtraUsageDisabledReason {
    /// The header value, or `None` for either of the two non-string states.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Disabled(reason) => Some(reason),
            Self::Uncached | Self::Enabled => None,
        }
    }

    /// Maps to: CC `services/claudeAiLimits.ts:443-444` — a processed response
    /// records `header ?? null`, so a missing header is `Enabled`, never
    /// `Uncached`.
    pub fn from_header(reason: Option<&str>) -> Self {
        match reason {
            Some(reason) => Self::Disabled(reason.to_string()),
            None => Self::Enabled,
        }
    }
}

impl Serialize for CachedExtraUsageDisabledReason {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // `Uncached` and `Enabled` both render as JSON null here; the disk
        // pipeline separates them by presence, not by value — see
        // [`global_config_disk_value`].
        match self {
            Self::Disabled(reason) => serializer.serialize_str(reason),
            Self::Uncached | Self::Enabled => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for CachedExtraUsageDisabledReason {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // Only reached when the key is present: the container's
        // `#[serde(default)]` resolves an absent key to `Uncached`.
        match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::Null => Ok(Self::Enabled),
            serde_json::Value::String(reason) => Ok(Self::Disabled(reason)),
            other => Err(serde::de::Error::custom(format!(
                "expected string or null for cachedExtraUsageDisabledReason, got {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct GlobalConfig {
    pub num_startups: u64,
    pub install_method: Option<String>,
    pub auto_updates: Option<bool>,
    pub auto_updates_protected_for_native: Option<bool>,
    pub doctor_shown_at_session: Option<u64>,
    pub last_release_notes_seen: Option<String>,
    pub last_onboarding_version: Option<String>,
    pub changelog_last_fetched: Option<u64>,
    pub cached_changelog: Option<String>,
    pub first_start_time: Option<String>,

    pub api_key_helper: Option<String>,
    pub oauth_account: Option<AccountInfo>,
    /// Maps to CC `utils/config.ts:549-551`
    /// `GlobalConfig.cachedExtraUsageDisabledReason`.
    pub cached_extra_usage_disabled_reason: CachedExtraUsageDisabledReason,
    pub primary_api_key: Option<String>,
    pub custom_api_keys: Option<HashMap<String, serde_json::Value>>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.customApiKeyResponses`.
    pub custom_api_key_responses: Option<CustomApiKeyResponses>,
    pub has_completed_onboarding: Option<bool>,
    /// Maps to CC `utils/config.ts:362` `GlobalConfig.subscriptionNoticeCount`.
    pub subscription_notice_count: Option<u32>,
    /// Maps to CC `utils/config.ts:363` `GlobalConfig.hasAvailableSubscription`.
    pub has_available_subscription: Option<bool>,
    /// Maps to CC `utils/config.ts:397` `GlobalConfig.claudeCodeFirstTokenDate`.
    /// Typed a string in CC, but `fetchAndStoreClaudeCodeFirstTokenDate`
    /// stores whatever the API returned, `null` for none: absent is "not
    /// fetched yet", `null` is "fetched, no date". Kept as JSON so neither is
    /// lost and an unexpected type does not fail the config's parse.
    #[serde(default, deserialize_with = "deserialize_present_value")]
    pub claude_code_first_token_date: Option<serde_json::Value>,
    pub has_acknowledged_cost_threshold: Option<bool>,
    pub has_seen_undercover_auto_notice: Option<bool>,
    pub has_seen_ultraplan_terms: Option<bool>,
    pub has_reset_auto_mode_opt_in_for_default_offer: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasCompletedClaudeInChromeOnboarding`.
    pub has_completed_claude_in_chrome_onboarding: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.claudeInChromeDefaultEnabled`.
    pub claude_in_chrome_default_enabled: Option<bool>,
    /// Maps to CC `utils/config.ts:497`
    /// `GlobalConfig.cachedChromeExtensionInstalled`: cached result of
    /// whether Chrome extension is installed.
    pub cached_chrome_extension_installed: Option<bool>,
    /// Maps to CC `utils/config.ts:500-503` `GlobalConfig.chromeExtension`:
    /// Chrome extension pairing state (persisted across sessions).
    pub chrome_extension: Option<ChromeExtension>,

    pub theme: Option<String>,
    pub editor_mode: Option<String>,
    pub verbose: Option<bool>,
    /// Cometix display preference: show thinking blocks expanded (default true;
    /// authoritative owner is the factory default in
    /// `create_official_default_global_config`). Single-source expansion
    /// control at the leaf (replaces CC's verbose gate).
    /// Cometix extension (no CC counterpart) — user-authorized L2 (v3 ruling, 2026-08-01); follows the CC verbose pattern (AppStateStore.ts:91).
    pub expand_thinking: Option<bool>,
    /// Cometix display preference: expand collapsed read/search groups (default
    /// true; authoritative owner is the factory default in
    /// `create_official_default_global_config`). Single-source expansion
    /// control at the leaf (replaces CC's verbose gate).
    /// Cometix extension (no CC counterpart) — user-authorized L2 (v3 ruling, 2026-08-01); follows the CC verbose pattern (AppStateStore.ts:91).
    pub expand_collapsed_read_search: Option<bool>,
    pub preferred_notif_channel: Option<String>,
    pub custom_notify_command: Option<String>,
    pub message_idle_notif_threshold_ms: Option<u64>,

    pub auto_compact_enabled: Option<bool>,
    /// Maps to CC global config `speculationEnabled` (ant-only consumer).
    pub speculation_enabled: Option<bool>,
    pub show_turn_duration: Option<bool>,
    #[serde(
        default,
        serialize_with = "serialize_global_config_env",
        deserialize_with = "deserialize_global_config_env"
    )]
    pub env: Option<IndexMap<String, String>>,
    pub queued_command_up_hint_count: Option<u32>,
    /// Maps to CC `utils/config.ts:378` `GlobalConfig.slackAppInstallCount`.
    pub slack_app_install_count: Option<u32>,
    pub diff_tool: Option<String>,
    pub file_checkpointing_enabled: Option<bool>,
    pub terminal_progress_bar_enabled: Option<bool>,
    /// Maps to CC `utils/config.ts:389` `GlobalConfig.showStatusInTerminalTab`.
    pub show_status_in_terminal_tab: Option<bool>,
    /// Maps to CC `utils/config.ts:392-394`, the three push-notification
    /// toggles `/config` shows under KAIROS.
    pub task_complete_notif_enabled: Option<bool>,
    pub input_needed_notif_enabled: Option<bool>,
    pub agent_push_notif_enabled: Option<bool>,
    pub spinner_tips_enabled: Option<bool>,
    pub prefers_reduced_motion: Option<bool>,
    pub thinking_enabled: Option<bool>,
    pub pr_status_footer_enabled: Option<bool>,
    pub copy_full_response: Option<bool>,
    pub copy_on_select: Option<bool>,
    pub respect_gitignore: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.permissionExplainerEnabled`.
    pub permission_explainer_enabled: Option<bool>,
    pub auto_connect_ide: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasIdeAutoConnectDialogBeenShown`.
    pub has_ide_auto_connect_dialog_been_shown: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasIdeOnboardingBeenShown`.
    pub has_ide_onboarding_been_shown: Option<HashMap<String, bool>>,
    pub ide_hint_shown_count: Option<u32>,
    pub auto_install_ide_extension: Option<bool>,
    pub todo_feature_enabled: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.remoteDialogSeen`.
    pub remote_dialog_seen: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.desktopUpsellSeenCount`.
    pub desktop_upsell_seen_count: Option<u32>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.desktopUpsellDismissed`.
    pub desktop_upsell_dismissed: Option<bool>,

    /// Keep the source JSON object until the MCP owner applies its schema.
    /// Unknown fields and explicit nulls must survive config caching/saving.
    #[serde(default, deserialize_with = "deserialize_present_value")]
    pub mcp_servers: Option<serde_json::Value>,
    pub claude_ai_mcp_ever_connected: Option<Vec<String>>,

    pub projects: HashMap<String, ProjectConfig>,

    /// CC reads `userID` alone (`config.ts:196`, `:1759-1765`,
    /// `buddy/companion.ts:121`); a `userId` key is an unknown one and stays
    /// in `other_global_fields`. An alias would read it as this field, and a
    /// save, which keeps unknown disk keys, would add `userID` beside it — a
    /// pair the next parse rejects as a duplicate field.
    #[serde(rename = "userID")]
    pub user_id: Option<String>,

    #[serde(default, deserialize_with = "deserialize_tips_history")]
    pub tips_history: Option<HashMap<String, u64>>,
    pub last_tip_time: Option<u64>,
    pub btw_use_count: Option<u32>,
    pub skill_usage: Option<HashMap<String, serde_json::Value>>,
    pub feedback_survey_state: Option<serde_json::Value>,
    pub transcript_share_dismissed: Option<bool>,
    pub companion: Option<serde_json::Value>,
    pub companion_muted: Option<bool>,
    pub has_seen_tasks_hint: Option<bool>,
    pub has_used_stash: Option<bool>,
    pub has_used_background_task: Option<bool>,
    /// Maps to CC `GlobalConfig.claudeCodeHints` show-once state.
    pub claude_code_hints: Option<ClaudeCodeHintsConfig>,
    /// Maps to CC `utils/config.ts:483-492`, the official marketplace
    /// auto-install state and its retry backoff. The fail reason is one of
    /// `policy_blocked`, `git_unavailable`, `gcs_unavailable`, `unknown`;
    /// the two times are `Date.now()` milliseconds.
    pub official_marketplace_auto_install_attempted: Option<bool>,
    pub official_marketplace_auto_installed: Option<bool>,
    pub official_marketplace_auto_install_fail_reason: Option<String>,
    pub official_marketplace_auto_install_retry_count: Option<u32>,
    pub official_marketplace_auto_install_last_attempt_time: Option<u64>,
    pub official_marketplace_auto_install_next_retry_time: Option<u64>,
    /// Maps to CC `utils/config.ts:505-508`, the LSP plugin recommendation
    /// preferences.
    pub lsp_recommendation_disabled: Option<bool>,
    pub lsp_recommendation_never_plugins: Option<Vec<String>>,
    pub lsp_recommendation_ignored_count: Option<u32>,
    pub show_expanded_todos: Option<bool>,
    /// Maps to CC `GlobalConfig.showSpinnerTree` — persisted expandedView
    /// 'teammates' leg (see state/onChangeAppState.ts:114-128).
    pub show_spinner_tree: Option<bool>,
    pub memory_usage_count: Option<u32>,
    pub prompt_queue_use_count: Option<u32>,

    pub cached_statsig_gates: Option<HashMap<String, bool>>,
    pub cached_dynamic_configs: Option<HashMap<String, serde_json::Value>>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.lastShownEmergencyTip`.
    pub last_shown_emergency_tip: Option<String>,
    /// Maps to CC `GlobalConfig.cachedGrowthBookFeatures`, populated by
    /// `services/analytics/growthbook.ts` remote-eval disk sync.
    pub cached_growth_book_features: Option<HashMap<String, serde_json::Value>>,
    /// Maps to CC `GlobalConfig.growthBookOverrides`, ant-only local overrides
    /// read by `getFeatureValue_CACHED_MAY_BE_STALE(...)` after env overrides.
    pub growth_book_overrides: Option<HashMap<String, serde_json::Value>>,
    /// Maps to CC `utils/config.ts:563-564`
    /// `GlobalConfig.additionalModelOptionsCache` — model picker entries
    /// fetched during bootstrap (`services/api/bootstrap.ts:136`) and appended
    /// by `utils/model/modelOptions.ts:480`. Absent until that fetch lands;
    /// each fetch overwrites the whole list rather than invalidating entries.
    pub additional_model_options_cache:
        Option<Vec<crate::utils::model::model_options::ModelOption>>,

    pub s1m_access_cache: Option<serde_json::Value>,
    pub s1m_non_subscriber_access_cache: Option<serde_json::Value>,
    pub passes_eligibility_cache: Option<serde_json::Value>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.passesUpsellSeenCount`.
    pub passes_upsell_seen_count: Option<u32>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasVisitedPasses`.
    pub has_visited_passes: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.passesLastSeenRemaining`.
    pub passes_last_seen_remaining: Option<u32>,
    pub overage_credit_grant_cache: Option<serde_json::Value>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.overageCreditUpsellSeenCount`.
    pub overage_credit_upsell_seen_count: Option<u32>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasVisitedExtraUsage`.
    pub has_visited_extra_usage: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.voiceNoticeSeenCount`.
    pub voice_notice_seen_count: Option<u32>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.opus1mMergeNoticeSeenCount`.
    pub opus_1m_merge_notice_seen_count: Option<u32>,

    pub iterm2_setup_in_progress: Option<bool>,
    pub iterm2_backup_path: Option<String>,
    pub apple_terminal_backup_path: Option<String>,
    pub apple_terminal_setup_in_progress: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.iterm2It2SetupComplete`.
    pub iterm2_it2_setup_complete: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.preferTmuxOverIterm2`.
    pub prefer_tmux_over_iterm2: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.teammateMode`.
    pub teammate_mode: Option<String>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.teammateDefaultModel`.
    /// Missing = hardcoded Opus fallback; JSON null = follow leader model;
    /// string = parse as user-specified model.
    #[serde(default, deserialize_with = "deserialize_nullable_string_option")]
    pub teammate_default_model: Option<Option<String>>,
    pub shift_enter_key_binding_installed: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.hasUsedBackslashReturn`.
    pub has_used_backslash_return: Option<bool>,
    /// Maps to CC `utils/config.ts` `GlobalConfig.optionAsMetaKeyInstalled`.
    pub option_as_meta_key_installed: Option<bool>,

    // ── RC (Remote Control) ──
    pub remote_control: Option<serde_json::Value>,
    pub remote_control_at_startup: Option<bool>,

    /// Preserve Claude Code global config fields that are not yet strongly
    /// modeled by Cometix. This mirrors the TS config object semantics and
    /// prevents future/unknown keys from being lost when saving.
    #[serde(flatten)]
    pub other_global_fields: HashMap<String, serde_json::Value>,
}

// Representation adapter for a raw JSON slot (the Global/Project `mcpServers`,
// `claudeCodeFirstTokenDate`): missing stays None; a present JSON null stays
// Some(Null), as in the JS object.
fn deserialize_present_value<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

fn deserialize_nullable_string_option<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Null => Ok(Some(None)),
        serde_json::Value::String(value) => Ok(Some(Some(value))),
        other => Err(serde::de::Error::custom(format!(
            "expected string or null for teammateDefaultModel, got {other}"
        ))),
    }
}

fn deserialize_tips_history<'de, D>(
    deserializer: D,
) -> Result<Option<HashMap<String, u64>>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(value) = Option::<serde_json::Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let Some(object) = value.as_object() else {
        return Ok(None);
    };

    let history = object
        .iter()
        .filter_map(|(key, value)| value.as_u64().map(|session| (key.clone(), session)))
        .collect::<HashMap<_, _>>();
    Ok((!history.is_empty()).then_some(history))
}

impl GlobalConfig {
    pub fn message_idle_notif_threshold_ms(&self) -> u64 {
        self.message_idle_notif_threshold_ms
            .unwrap_or(DEFAULT_MESSAGE_IDLE_NOTIF_THRESHOLD_MS)
    }
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            num_startups: 0,
            install_method: None,
            auto_updates: None,
            auto_updates_protected_for_native: None,
            doctor_shown_at_session: None,
            last_release_notes_seen: None,
            last_onboarding_version: None,
            changelog_last_fetched: None,
            cached_changelog: None,
            first_start_time: None,
            api_key_helper: None,
            oauth_account: None,
            cached_extra_usage_disabled_reason: CachedExtraUsageDisabledReason::Uncached,
            primary_api_key: None,
            custom_api_keys: None,
            custom_api_key_responses: None,
            has_completed_onboarding: None,
            subscription_notice_count: None,
            has_available_subscription: None,
            claude_code_first_token_date: None,
            has_acknowledged_cost_threshold: None,
            has_seen_undercover_auto_notice: None,
            has_seen_ultraplan_terms: None,
            has_reset_auto_mode_opt_in_for_default_offer: None,
            has_completed_claude_in_chrome_onboarding: None,
            claude_in_chrome_default_enabled: None,
            cached_chrome_extension_installed: None,
            chrome_extension: None,
            theme: None,
            editor_mode: None,
            verbose: None,
            expand_thinking: None,
            expand_collapsed_read_search: None,
            preferred_notif_channel: None,
            custom_notify_command: None,
            message_idle_notif_threshold_ms: None,
            auto_compact_enabled: None,
            speculation_enabled: None,
            show_turn_duration: None,
            env: None,
            queued_command_up_hint_count: None,
            slack_app_install_count: None,
            diff_tool: None,
            file_checkpointing_enabled: None,
            terminal_progress_bar_enabled: None,
            show_status_in_terminal_tab: None,
            task_complete_notif_enabled: None,
            input_needed_notif_enabled: None,
            agent_push_notif_enabled: None,
            spinner_tips_enabled: None,
            prefers_reduced_motion: None,
            thinking_enabled: None,
            pr_status_footer_enabled: None,
            copy_full_response: None,
            copy_on_select: None,
            respect_gitignore: None,
            permission_explainer_enabled: None,
            auto_connect_ide: None,
            has_ide_auto_connect_dialog_been_shown: None,
            has_ide_onboarding_been_shown: None,
            ide_hint_shown_count: None,
            auto_install_ide_extension: None,
            todo_feature_enabled: None,
            remote_dialog_seen: None,
            desktop_upsell_seen_count: None,
            desktop_upsell_dismissed: None,
            mcp_servers: None,
            claude_ai_mcp_ever_connected: None,
            projects: HashMap::new(),
            user_id: None,
            tips_history: None,
            last_tip_time: None,
            btw_use_count: None,
            skill_usage: None,
            feedback_survey_state: None,
            transcript_share_dismissed: None,
            companion: None,
            companion_muted: None,
            has_seen_tasks_hint: None,
            has_used_stash: None,
            has_used_background_task: None,
            claude_code_hints: None,
            official_marketplace_auto_install_attempted: None,
            official_marketplace_auto_installed: None,
            official_marketplace_auto_install_fail_reason: None,
            official_marketplace_auto_install_retry_count: None,
            official_marketplace_auto_install_last_attempt_time: None,
            official_marketplace_auto_install_next_retry_time: None,
            lsp_recommendation_disabled: None,
            lsp_recommendation_never_plugins: None,
            lsp_recommendation_ignored_count: None,
            show_expanded_todos: None,
            show_spinner_tree: None,
            memory_usage_count: None,
            prompt_queue_use_count: None,
            cached_statsig_gates: None,
            cached_dynamic_configs: None,
            last_shown_emergency_tip: None,
            cached_growth_book_features: None,
            growth_book_overrides: None,
            additional_model_options_cache: None,
            s1m_access_cache: None,
            s1m_non_subscriber_access_cache: None,
            passes_eligibility_cache: None,
            passes_upsell_seen_count: None,
            has_visited_passes: None,
            passes_last_seen_remaining: None,
            overage_credit_grant_cache: None,
            overage_credit_upsell_seen_count: None,
            has_visited_extra_usage: None,
            voice_notice_seen_count: None,
            opus_1m_merge_notice_seen_count: None,
            iterm2_setup_in_progress: None,
            iterm2_backup_path: None,
            apple_terminal_backup_path: None,
            apple_terminal_setup_in_progress: None,
            iterm2_it2_setup_complete: None,
            prefer_tmux_over_iterm2: None,
            teammate_mode: None,
            teammate_default_model: None,
            shift_enter_key_binding_installed: None,
            has_used_backslash_return: None,
            option_as_meta_key_installed: None,
            remote_control: None,
            remote_control_at_startup: None,
            other_global_fields: HashMap::new(),
        }
    }
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

fn create_official_default_global_config() -> GlobalConfig {
    let mut config = GlobalConfig::default();

    config.theme = Some("dark".to_string());
    config.preferred_notif_channel = Some("auto".to_string());
    config.verbose = Some(false);
    config.expand_thinking = Some(true);
    config.expand_collapsed_read_search = Some(true);
    config.editor_mode = Some("normal".to_string());
    config.auto_compact_enabled = Some(true);
    config.show_turn_duration = Some(true);
    config.queued_command_up_hint_count = Some(0);
    config.diff_tool = Some("auto".to_string());
    config.env = Some(IndexMap::new());
    config.memory_usage_count = Some(0);
    config.prompt_queue_use_count = Some(0);
    config.respect_gitignore = Some(true);
    config.has_seen_tasks_hint = Some(false);
    config.has_used_stash = Some(false);
    config.has_used_background_task = Some(false);
    config.custom_api_key_responses = Some(CustomApiKeyResponses {
        approved: Some(Vec::new()),
        rejected: Some(Vec::new()),
    });
    config.tips_history = Some(HashMap::new());
    config.btw_use_count = Some(0);
    config.todo_feature_enabled = Some(true);
    config.show_expanded_todos = Some(false);
    config.message_idle_notif_threshold_ms = Some(DEFAULT_MESSAGE_IDLE_NOTIF_THRESHOLD_MS);
    config.auto_connect_ide = Some(false);
    config.auto_install_ide_extension = Some(true);
    config.file_checkpointing_enabled = Some(true);
    config.terminal_progress_bar_enabled = Some(true);
    config.cached_statsig_gates = Some(HashMap::new());
    config.cached_dynamic_configs = Some(HashMap::new());
    config.cached_growth_book_features = Some(HashMap::new());
    config.copy_full_response = Some(false);

    config
}

/// The JSON form of [`create_official_default_global_config`]. CC has one
/// factory, `createDefaultGlobalConfig()` (`config.ts:585-623`), for both the
/// fallback when the file is missing and the defaults merged under a file
/// that exists; deriving this from the struct keeps the two paths equal. (They
/// used to differ: six fields lived only here, so a missing file read back
/// without `diffTool` and `respectGitignore`.)
fn create_official_default_global_config_value() -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::to_value(
        create_official_default_global_config(),
    )?)
}

fn remove_null_object_fields_recursively(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.retain(|_, nested_value| {
                remove_null_object_fields_recursively(nested_value);
                !nested_value.is_null()
            });
        }
        serde_json::Value::Array(array) => {
            for nested_value in array {
                remove_null_object_fields_recursively(nested_value);
            }
        }
        _ => {}
    }
}

/// Keys whose JSON `null` is a distinct persisted state rather than "unset",
/// so neither the disk merge nor the save filter may collapse it into absence.
const NULL_BEARING_GLOBAL_CONFIG_KEYS: &[&str] = &[
    "teammateDefaultModel",
    "cachedExtraUsageDisabledReason",
    "mcpServers",
    "claudeCodeFirstTokenDate",
];

/// A path into the disk config (a key, an entry under it, a field of that
/// entry) whose value no typed field can hold.
type UntypedPath = Vec<String>;

/// `projects.<path>.<field>`: deep enough to keep one project's bad field
/// from costing the others, or that project its other fields.
const UNTYPED_PATH_MAX_DEPTH: usize = 3;

/// The last disk object the search ran on, and what it found: loads, the
/// freshness watcher and saves re-read an unchanged file between writes, and
/// a search over many projects costs a parse per field.
static UNTYPED_PATHS_MEMO: std::sync::Mutex<
    Option<(serde_json::Map<String, serde_json::Value>, Vec<UntypedPath>)>,
> = std::sync::Mutex::new(None);

/// Maps to: CC `config.ts:1439-1443` `{...createDefault(), ...parsedConfig}`.
/// CC checks no type, so a value of the wrong type reaches its readers as it
/// is. The port's typed parse fails on one such value as a whole, and a
/// whole-config failure used to fall back to the defaults, which the next
/// save then wrote over every known key of the file CC shares. Instead, the
/// smallest paths the parse fails on fall back to their defaults alone; a
/// save keeps their disk values, as it keeps everything it did not change
/// ([`merge_changes_into_disk_value`]).
fn merge_disk_config_with_official_defaults(
    mut disk_value: serde_json::Value,
) -> anyhow::Result<GlobalConfig> {
    migrate_config_fields_value(&mut disk_value);
    let mut merged_value = create_official_default_global_config_value()?;
    remove_null_object_fields_recursively(&mut merged_value);

    let Some(disk_object) = disk_value.as_object() else {
        return Ok(serde_json::from_value(disk_value)?);
    };
    let mut disk_object: serde_json::Map<String, serde_json::Value> = disk_object
        .iter()
        .filter(|(key, value)| {
            !value.is_null() || NULL_BEARING_GLOBAL_CONFIG_KEYS.contains(&key.as_str())
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let merge = |merged_value: &mut serde_json::Value,
                 disk_object: &serde_json::Map<String, serde_json::Value>| {
        if let Some(default_object) = merged_value.as_object_mut() {
            for (key, value) in disk_object {
                default_object.insert(key.clone(), value.clone());
            }
        }
    };

    let defaults = merged_value.clone();
    merge(&mut merged_value, &disk_object);
    if let Ok(config) = GlobalConfig::deserialize(&merged_value) {
        return Ok(config);
    }

    let remembered = UNTYPED_PATHS_MEMO.lock().ok().and_then(|memo| {
        memo.as_ref()
            .filter(|(object, _)| *object == disk_object)
            .map(|(_, untyped)| untyped.clone())
    });
    let untyped = match remembered {
        Some(untyped) => untyped,
        None => {
            let mut untyped = Vec::new();
            collect_untyped_global_config_paths(
                &mut Vec::new(),
                &serde_json::Value::Object(disk_object.clone()),
                &mut untyped,
            );
            crate::utils::debug::log_for_debugging(&format!(
                "Global config values of an unexpected type read as defaults: {}",
                untyped
                    .iter()
                    .map(|path| format!("{path:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if let Ok(mut memo) = UNTYPED_PATHS_MEMO.lock() {
                *memo = Some((disk_object.clone(), untyped.clone()));
            }
            untyped
        }
    };
    for path in &untyped {
        remove_value_at(&mut disk_object, path);
    }
    let mut merged_value = defaults;
    merge(&mut merged_value, &disk_object);
    Ok(serde_json::from_value(merged_value)?)
}

/// Whether `GlobalConfig` takes `value` at `path` with every other field
/// left out (the container defaults them).
fn global_config_types_at(path: &[String], value: &serde_json::Value) -> bool {
    let mut wrapped = value.clone();
    for key in path.iter().rev() {
        wrapped = serde_json::Value::Object(serde_json::Map::from_iter([(key.clone(), wrapped)]));
    }
    GlobalConfig::deserialize(&wrapped).is_ok()
}

/// The paths under `path` the typed parse fails on, each as short as it can
/// be: an object that fails descends into its entries, unless it fails empty
/// or its entries only fail together, when it is the path itself.
fn collect_untyped_global_config_paths(
    path: &mut Vec<String>,
    value: &serde_json::Value,
    out: &mut Vec<UntypedPath>,
) {
    if global_config_types_at(path, value) {
        return;
    }
    if path.len() < UNTYPED_PATH_MAX_DEPTH
        && let serde_json::Value::Object(map) = value
        && global_config_types_at(path, &serde_json::Value::Object(serde_json::Map::new()))
    {
        let start = out.len();
        for (key, child) in map {
            path.push(key.clone());
            collect_untyped_global_config_paths(path, child, out);
            path.pop();
        }
        let mut pruned = map.clone();
        for child_path in &out[start..] {
            remove_value_at(&mut pruned, &child_path[path.len()..]);
        }
        if out.len() > start && global_config_types_at(path, &serde_json::Value::Object(pruned)) {
            return;
        }
        out.truncate(start);
    }
    out.push(path.clone());
}

fn value_at<'a>(value: &'a serde_json::Value, path: &[String]) -> Option<&'a serde_json::Value> {
    path.iter()
        .try_fold(value, |value, key| value.as_object()?.get(key))
}

fn remove_value_at(object: &mut serde_json::Map<String, serde_json::Value>, path: &[String]) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut object = object;
    for key in parents {
        let Some(next) = object
            .get_mut(key)
            .and_then(serde_json::Value::as_object_mut)
        else {
            return;
        };
        object = next;
    }
    object.remove(last);
}

/// A config before or after a save's update, in the two forms a change can
/// show in: the typed value, and the disk value, which tells apart states the
/// typed value serializes alike (`Uncached` and `Enabled` are both null) and
/// leaves a null parent out.
struct ConfigForms {
    typed: serde_json::Value,
    disk: serde_json::Value,
}

impl ConfigForms {
    fn of(config: &GlobalConfig) -> anyhow::Result<Self> {
        Ok(Self {
            typed: serde_json::to_value(config)?,
            disk: global_config_disk_value(config)?,
        })
    }
}

/// Maps to: CC `config.ts:1227-1239`: the update spread over the config the
/// save re-read, and that whole object written, less the values equal to a
/// default. The disk object is the base, so what the update left alone keeps
/// the value read — one of a type the port cannot hold, a field newer than
/// the port, a number in its own notation — and what it changed takes the
/// typed value. A change is followed down to a project's field, or to an
/// entry of any other object, as CC's updates spread
/// (`{...current.projects, [path]: newProjectConfig}`, `:1652-1658`); an
/// array, a value at that depth, or the `oauthAccount` of another account
/// is written whole.
fn merge_changes_into_disk_value(
    disk: &serde_json::Value,
    before: &ConfigForms,
    after: &ConfigForms,
) -> serde_json::Value {
    let mut output = match disk {
        serde_json::Value::Object(object) => object.clone(),
        _ => serde_json::Map::new(),
    };
    merge_changes_at(&mut output, &mut Vec::new(), before, after);
    serde_json::Value::Object(output)
}

fn merge_changes_at(
    output: &mut serde_json::Map<String, serde_json::Value>,
    path: &mut Vec<String>,
    before: &ConfigForms,
    after: &ConfigForms,
) {
    let mut keys: Vec<String> = output.keys().cloned().collect();
    for value in [&before.typed, &before.disk, &after.typed, &after.disk] {
        if let Some(object) = value_at(value, path).and_then(serde_json::Value::as_object) {
            keys.extend(object.keys().cloned());
        }
    }
    let mut seen = std::collections::HashSet::new();
    keys.retain(|key| seen.insert(key.clone()));

    for key in keys {
        path.push(key.clone());
        let unchanged = value_at(&before.typed, path) == value_at(&after.typed, path)
            && value_at(&before.disk, path) == value_at(&after.disk, path);
        if !unchanged {
            let written = value_at(&after.disk, path);
            let depth = if path[0] == "projects" { 3 } else { 2 };
            let descend = path.len() < depth
                && written.is_some_and(serde_json::Value::is_object)
                && output.get(&key).is_some_and(serde_json::Value::is_object)
                && same_oauth_account(path, before, after);
            match (descend, output.get_mut(&key)) {
                (true, Some(serde_json::Value::Object(child))) => {
                    merge_changes_at(child, path, before, after);
                }
                _ => match written {
                    Some(value) => {
                        output.insert(key, value.clone());
                    }
                    None => {
                        output.shift_remove(&key);
                    }
                },
            }
        }
        path.pop();
    }
}

/// CC replaces `oauthAccount` whole when it stores an account
/// (`services/oauth/client.ts:564`), and spreads it to update the account
/// it holds (`:232-236`): an entry-wise merge only for the same account in
/// the same organization, so another's fields newer than the port go.
fn same_oauth_account(path: &[String], before: &ConfigForms, after: &ConfigForms) -> bool {
    if path.len() != 1 || path[0] != "oauthAccount" {
        return true;
    }
    let identity = |forms: &ConfigForms| {
        ["accountUuid", "emailAddress", "organizationUuid"].map(|key| {
            value_at(&forms.typed, &["oauthAccount".to_string(), key.to_string()]).cloned()
        })
    };
    identity(before) == identity(after)
}

fn migrate_config_fields_value(value: &mut serde_json::Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.contains_key("installMethod") {
        return;
    }

    let legacy_status = object
        .get("autoUpdaterStatus")
        .and_then(|value| value.as_str())
        .map(str::to_string);

    // CC `config.ts:930-951`: with no legacy status (`case undefined`) the
    // defaults stand — `installMethod` still becomes 'unknown' and
    // `autoUpdates` `?? true`, so /doctor reads "unknown", not "not set".
    let mut install_method = "unknown";
    let mut auto_updates = object
        .get("autoUpdates")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);

    match legacy_status.as_deref() {
        Some("migrated") => install_method = "local",
        Some("installed") => install_method = "native",
        Some("disabled") => auto_updates = false,
        Some("enabled" | "no_permissions" | "not_configured") => install_method = "global",
        _ => {}
    }

    object.insert(
        "installMethod".to_string(),
        serde_json::Value::String(install_method.to_string()),
    );
    object.insert(
        "autoUpdates".to_string(),
        serde_json::Value::Bool(auto_updates),
    );
}

fn remove_project_history_from_value(value: &mut serde_json::Value) {
    let Some(projects) = value
        .get_mut("projects")
        .and_then(|value| value.as_object_mut())
    else {
        return;
    };
    for project in projects.values_mut() {
        if let Some(project_object) = project.as_object_mut() {
            project_object.shift_remove("history");
        }
    }
}

/// The config as an object to spread a key over and parse back, every state
/// kept: a field left unset is absent, not null, so the keys whose null is a
/// state of its own (`teammateDefaultModel`, `cachedExtraUsageDisabledReason`
/// …) read back as they were. CC's ConfigTool spreads the config it read
/// (`ConfigTool.ts:326-329`).
pub(crate) fn global_config_spreadable_object(
    config: &GlobalConfig,
) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    let disk = global_config_disk_value(config)?;
    let mut object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::to_value(config)?)?;
    object.retain(|key, value| !value.is_null() || disk.get(key).is_some());
    Ok(object)
}

/// The config as the file holds it: nulls left out, but for the keys whose
/// null is a state of its own. Values equal to a default stay — the save
/// filters those at the end ([`remove_default_values`]), so a container an
/// update leaves at its default still merges entry by entry.
fn global_config_disk_value(config: &GlobalConfig) -> anyhow::Result<serde_json::Value> {
    let mut config_value = serde_json::to_value(config)?;
    remove_null_object_fields_recursively(&mut config_value);

    // These two source-owned slots are already raw JSON, not typed Option
    // fields. Restore their current values after the legacy typed-field
    // cleanup, at the exact Global/Project paths only. This reads the live
    // config being saved, so changes/removals cannot be overridden by old raw
    // disk data or a second mirror of the same configuration.
    if let Some(mcp_servers) = &config.mcp_servers {
        config_value["mcpServers"] = mcp_servers.clone();
    }
    if let Some(projects) = config_value
        .get_mut("projects")
        .and_then(serde_json::Value::as_object_mut)
    {
        for (name, project) in &config.projects {
            if let Some(mcp_servers) = &project.mcp_servers
                && let Some(value) = projects.get_mut(name)
            {
                value["mcpServers"] = mcp_servers.clone();
            }
        }
    }

    if let Some(config_object) = config_value.as_object_mut() {
        // `teammateDefaultModel` intentionally uses JSON null as a distinct
        // persisted state. Missing = hardcoded default; null = follow leader.
        if config.teammate_default_model == Some(None) {
            config_object.insert("teammateDefaultModel".to_string(), serde_json::Value::Null);
        }

        // Likewise for `claudeCodeFirstTokenDate`: missing = not fetched yet;
        // null = fetched, no date.
        if config.claude_code_first_token_date == Some(serde_json::Value::Null) {
            config_object.insert(
                "claudeCodeFirstTokenDate".to_string(),
                serde_json::Value::Null,
            );
        }

        // Likewise for `cachedExtraUsageDisabledReason`: missing = no cache
        // yet; null = a response carried no disabled reason.
        if config.cached_extra_usage_disabled_reason == CachedExtraUsageDisabledReason::Enabled {
            config_object.insert(
                "cachedExtraUsageDisabledReason".to_string(),
                serde_json::Value::Null,
            );
        }
    }

    Ok(config_value)
}

/// Maps to: CC `config.ts:1235-1239` `pickBy(mergedConfig, value !==
/// defaultConfig[key])`: a top-level value equal to its default is not
/// written, whether this save changed it or read it so.
fn remove_default_values(output_value: &mut serde_json::Value) -> anyhow::Result<()> {
    let mut default_value = create_official_default_global_config_value()?;
    remove_null_object_fields_recursively(&mut default_value);
    if let (Some(output_object), Some(default_object)) =
        (output_value.as_object_mut(), default_value.as_object())
    {
        output_object.retain(|key, value| default_object.get(key) != Some(value));
    }
    Ok(())
}

fn current_time_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn system_time_to_millis(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn read_config_file_stats(path: &Path) -> Option<ConfigFileStats> {
    fs::metadata(path).ok().as_ref().map(config_file_stats)
}

fn config_file_stats(metadata: &fs::Metadata) -> ConfigFileStats {
    ConfigFileStats {
        mtime_ms: metadata
            .modified()
            .ok()
            .map(system_time_to_millis)
            .unwrap_or(0),
        size: metadata.len(),
    }
}

fn remember_last_read_file_stats(stats: Option<ConfigFileStats>) {
    if let Ok(mut slot) = LAST_READ_FILE_STATS.write() {
        *slot = stats;
    }
}

fn read_cached_global_config(path: &Path, stats: Option<ConfigFileStats>) -> Option<GlobalConfig> {
    let cache = GLOBAL_CONFIG_CACHE.read().ok()?;
    let cache = cache.as_ref()?;
    if cache.path != path {
        return None;
    }
    if let Some(stats) = stats {
        if stats.mtime_ms > cache.mtime_ms {
            return None;
        }
    }
    CONFIG_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    Some(cache.config.clone())
}

fn write_through_global_config_cache(path: &Path, config: GlobalConfig) {
    if let Ok(mut cache) = GLOBAL_CONFIG_CACHE.write() {
        *cache = Some(GlobalConfigCacheEntry {
            path: path.to_path_buf(),
            config,
            // Match Claude Code's overshoot strategy: our in-memory snapshot is
            // authoritative immediately after a successful write.
            mtime_ms: current_time_millis(),
        });
        GLOBAL_CONFIG_CACHE_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
    remember_last_read_file_stats(None);
}

/// The cache generation to pass to [`cache_global_config`], taken before
/// the file is stat'd and read.
fn global_config_cache_generation() -> u64 {
    GLOBAL_CONFIG_CACHE_GENERATION.load(Ordering::SeqCst)
}

/// Caches what a read of the file found, unless the cache moved on since
/// `read_from` (taken before the read): a write-through or another read
/// that finished in the meantime is at least as new, and storing over it
/// would put back a snapshot older than what is on disk under stats that no
/// later read sees as stale. CC's watcher makes the same check after its read
/// (`config.ts:1013-1015`); its startup read is synchronous and cannot
/// interleave, while here any thread can read the file while another saves.
fn cache_global_config(
    path: PathBuf,
    config: GlobalConfig,
    stats: Option<ConfigFileStats>,
    read_from: u64,
) -> bool {
    let Ok(mut cache) = GLOBAL_CONFIG_CACHE.write() else {
        return false;
    };
    if GLOBAL_CONFIG_CACHE_GENERATION.load(Ordering::SeqCst) != read_from {
        return false;
    }
    *cache = Some(GlobalConfigCacheEntry {
        path,
        config,
        mtime_ms: stats
            .map(|file_stats| file_stats.mtime_ms)
            .unwrap_or_else(current_time_millis),
    });
    GLOBAL_CONFIG_CACHE_GENERATION.fetch_add(1, Ordering::SeqCst);
    drop(cache);
    remember_last_read_file_stats(stats);
    true
}

fn cached_global_config_mtime_ms(path: &Path) -> Option<u128> {
    let cache = GLOBAL_CONFIG_CACHE.read().ok()?;
    let cache = cache.as_ref()?;
    (cache.path == path).then_some(cache.mtime_ms)
}

fn start_global_config_freshness_watcher() {
    if cfg!(test) {
        return;
    }
    if FRESHNESS_WATCHER_STARTED.swap(true, Ordering::Relaxed) {
        return;
    }

    let path = crate::utils::env::get_global_claude_file();
    // The launchers' first config load starts this thread before
    // `process_env::publish_startup_environment` writes the real environment,
    // so it must never reach libc's getenv (no `node_os::homedir`, local time
    // or DNS here).
    let _ = thread::Builder::new()
        .name("cometix-global-config-freshness".to_string())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(CONFIG_FRESHNESS_POLL_MS));

                let read_from = global_config_cache_generation();
                let Some(stats) = read_config_file_stats(&path) else {
                    continue;
                };
                if cached_global_config_mtime_ms(&path)
                    .is_some_and(|mtime_ms| stats.mtime_ms <= mtime_ms)
                {
                    continue;
                }

                let Ok(config) =
                    read_global_config_value(&path).and_then(load_global_config_from_value)
                else {
                    continue;
                };
                // CC `config.ts:1013-1015`: a write-through that landed while
                // reading wins over this snapshot.
                cache_global_config(path.clone(), config, Some(stats), read_from);
            }
        });
}

pub fn get_config_cache_stats() -> (u64, u64) {
    (
        CONFIG_CACHE_HITS.load(Ordering::Relaxed),
        CONFIG_CACHE_MISSES.load(Ordering::Relaxed),
    )
}

pub fn report_config_cache_stats() -> (u64, u64) {
    let hits = CONFIG_CACHE_HITS.swap(0, Ordering::Relaxed);
    let misses = CONFIG_CACHE_MISSES.swap(0, Ordering::Relaxed);
    (hits, misses)
}

/// Maps to: CC `utils/config.ts:1439` `jsonParse(stripBOM(fileContent))`; a
/// lone surrogate escape is not corruption.
fn read_global_config_value(path: &Path) -> anyhow::Result<serde_json::Value> {
    let content = fs::read_to_string(path)?;
    let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
    match crate::utils::json::parse_json_value(content) {
        Ok(value) => Ok(value),
        // CC `config.ts:1444-1448`.
        Err(error) => {
            let mut default_config = create_official_default_global_config_value()?;
            remove_null_object_fields_recursively(&mut default_config);
            Err(crate::utils::errors::ConfigParseError::new(
                error.to_string(),
                path.display().to_string(),
                default_config,
            )
            .into())
        }
    }
}

fn load_global_config_from_value(value: serde_json::Value) -> anyhow::Result<GlobalConfig> {
    merge_disk_config_with_official_defaults(value)
}

/// Maps to: CC `getConfig` on a file that does not parse, without
/// `throwOnInvalid` (`config.ts:1503-1581`): says so, keeps a copy unless one
/// with the same content is there, and names a backup that can be restored.
fn backup_corrupted_config(path: &Path, content: &str, message: &str) {
    // Ink takes `process.stderr.write` while mounted and logs what it gets
    // (`ink.tsx:247-250`, `:1866-1890`): a terminal session shows no line.
    let report = |line: String| {
        if crate::bootstrap::state::get_is_non_interactive_session() {
            eprintln!("{line}");
        } else {
            tracing::warn!("[stderr] {line}");
        }
    };
    let file = path.display();
    report(format!(
        "\nClaude configuration file at {file} is corrupted: {message}"
    ));
    let backup_dir = get_config_backup_dir();
    if fs::create_dir_all(&backup_dir).is_err() {
        return;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".claude.json");
    let prefix = format!("{file_name}.corrupted.");
    let already_backed_up = fs::read_dir(&backup_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .any(|entry| fs::read_to_string(entry.path()).is_ok_and(|backup| backup == content));
    if already_backed_up {
        report("The corrupted file has already been backed up.".to_string());
    } else {
        let backup_path = backup_dir.join(format!("{prefix}{}", current_time_millis()));
        // A copy, so the backup keeps the file's mode. CC ignores its failure
        // and still names the path.
        let _ = fs::copy(path, &backup_path);
        report(format!(
            "The corrupted file has been backed up to: {}",
            backup_path.display()
        ));
    }
    report(match find_most_recent_backup(path) {
        Some(backup) => {
            let backup = backup.display();
            format!(
                "A backup file exists at: {backup}\nYou can manually restore it by running: cp \"{backup}\" \"{file}\"\n"
            )
        }
        None => String::new(),
    });
}

fn read_global_config_value_or_default(path: &Path) -> serde_json::Value {
    match fs::read_to_string(path) {
        Ok(content) => {
            let content_without_bom = content.strip_prefix('\u{feff}').unwrap_or(&content);
            match crate::utils::json::parse_json_value(content_without_bom) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!("Failed to parse {}: {}", path.display(), error);
                    backup_corrupted_config(path, &content, &error.to_string());
                    serde_json::json!({})
                }
            }
        }
        Err(_) => serde_json::json!({}),
    }
}

fn create_config_backup(path: &Path) {
    if !path.exists() {
        return;
    }

    let backup_dir = get_config_backup_dir();
    if let Err(error) = fs::create_dir_all(&backup_dir) {
        tracing::warn!(
            "Failed to create config backup dir {}: {}",
            backup_dir.display(),
            error
        );
        return;
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".claude.json");
    let backup_prefix = format!("{file_name}.backup.");
    let now = current_time_millis();

    let mut backups = match fs::read_dir(&backup_dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                name.starts_with(&backup_prefix)
                    .then_some((name, entry.path()))
            })
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };

    backups.sort_by(|left, right| right.0.cmp(&left.0));
    // CC `Number(mostRecentBackup.split('.backup.').pop())`, 0 without one.
    let most_recent_timestamp = backups.first().map_or(0.0, |(name, _)| {
        crate::utils::string_utils::js_string_to_number(
            name.split(".backup.").last().unwrap_or_default(),
        )
    });
    let should_create_backup = most_recent_timestamp.is_nan()
        || now as f64 - most_recent_timestamp >= MIN_CONFIG_BACKUP_INTERVAL_MS as f64;

    if should_create_backup {
        let backup_path = backup_dir.join(format!("{backup_prefix}{now}"));
        if let Err(error) = fs::copy(path, backup_path) {
            tracing::warn!("Failed to backup config {}: {}", path.display(), error);
        }
    }

    let mut cleanup_backups = match fs::read_dir(&backup_dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                name.starts_with(&backup_prefix)
                    .then_some((name, entry.path()))
            })
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    cleanup_backups.sort_by(|left, right| right.0.cmp(&left.0));

    for (_, old_backup_path) in cleanup_backups.into_iter().skip(MAX_CONFIG_BACKUPS) {
        let _ = fs::remove_file(old_backup_path);
    }
}

/// Maps to: CC `utils/config.ts:1153-1324` `saveConfigWithLock` for the
/// global config file (first, Cometix-only, an earlier build's stale lock
/// file is cleared: [`remove_old_build_lock_file`]):
/// 1. `lockSync(file, { lockfilePath: file + '.lock' })`, proper-lockfile's
///    lock directory (`utils/lockfile.rs`), shared with CC: no retries, so a
///    held lock — or a file that does not exist yet, which `realpath` cannot
///    resolve — fails at once, for the caller's unlocked fallback;
/// 2. an acquisition over 100 ms logged with `tengu_config_lock_contention`;
/// 3. `tengu_config_stale_write` when the file changed since it was last
///    read;
/// 4. the file read again, and nothing written when that would lose the
///    cached auth state (`tengu_config_auth_loss_prevented`, GH #3117);
/// 5. the update, nothing written when it changes nothing, else the backup,
///    the write and the cache written through; the lock released on return.
///
/// `cached` is CC's `globalConfigCache.config`, as the save began. The
/// updater may run again in the caller's fallback, as CC's pure updater does.
///
/// Deviation: CC's `release()` in `finally` (`:1324-1328`) can throw after
/// the write, sending a written save to the fallback, which runs the updater
/// over the written file a second time; the port's release drops its error
/// (`LockRelease`'s `Drop`), so a written save is never redone.
fn save_config_with_lock(
    path: &Path,
    cached: &GlobalConfig,
    kind: SaveKind,
    updater: &mut impl FnMut(&mut GlobalConfig),
) -> anyhow::Result<()> {
    let start_time = current_time_millis();
    let mut lockfile_path = path.as_os_str().to_owned();
    lockfile_path.push(".lock");
    let lockfile_path = PathBuf::from(lockfile_path);
    remove_old_build_lock_file(&lockfile_path);
    let _release = crate::utils::lockfile::lock_sync(
        path,
        crate::utils::lockfile::LockOptions {
            lockfile_path: Some(lockfile_path),
            on_compromised: Some(std::sync::Arc::new(|error| {
                // Default onCompromised throws from a setTimeout callback, which
                // becomes an unhandled exception. Log instead -- the lock being
                // stolen (e.g. after a 10s event-loop stall) is recoverable.
                crate::utils::debug::log_for_debugging_with_level(
                    &format!("Config lock compromised: Error: {error}"),
                    crate::utils::debug::DebugLogLevel::Error,
                );
            })),
            ..Default::default()
        },
    )?;
    let lock_time = current_time_millis().saturating_sub(start_time);
    if lock_time > 100 {
        crate::utils::debug::log_for_debugging(
            "Lock acquisition took longer than expected - another Claude instance may be running",
        );
        crate::services::analytics::log_event(
            "tengu_config_lock_contention",
            serde_json::json!({ "lock_time_ms": lock_time as u64 }),
        );
    }

    // Check for stale write - file changed since we last read it
    let last_read = LAST_READ_FILE_STATS.read().ok().and_then(|stats| *stats);
    if let Some(last_read) = last_read {
        match fs::metadata(path) {
            Ok(metadata) => {
                if let Some(event) = stale_write_event(last_read, config_file_stats(&metadata)) {
                    crate::services::analytics::log_event("tengu_config_stale_write", event);
                }
            }
            // File doesn't exist yet, no stale check needed
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    // Re-read the current config to get latest state. If the file is
    // momentarily corrupted (concurrent writes, kill-during-write), this
    // returns defaults -- we must not write those back over good config.
    let original_disk_value = read_global_config_value_or_default(path);
    let Some(mut current_config) = reread_config_for_save(&original_disk_value) else {
        return Ok(());
    };
    if would_lose_auth_state(cached, &current_config) {
        crate::utils::debug::log_for_debugging_with_level(
            "saveConfigWithLock: re-read config is missing auth that cache has; refusing to write to avoid wiping ~/.claude.json. See GH #3117.",
            crate::utils::debug::DebugLogLevel::Error,
        );
        crate::services::analytics::log_event(
            "tengu_config_auth_loss_prevented",
            serde_json::json!({}),
        );
        return Ok(());
    }

    let Some(output_value) =
        updated_config_value(&original_disk_value, &mut current_config, kind, updater)?
    else {
        return Ok(());
    };
    if output_value == original_disk_value {
        // CC writes the same content again and takes the update into its
        // cache (`:827-833`); only the write is spared.
        write_through_global_config_cache(path, current_config);
        return Ok(());
    }

    create_config_backup(path);
    #[cfg(test)]
    if FAIL_NEXT_LOCKED_WRITE_FOR_TEST.swap(false, Ordering::SeqCst) {
        anyhow::bail!("EIO: i/o error, write (injected)");
    }
    write_config_value(path, &output_value)?;
    write_through_global_config_cache(path, current_config);
    Ok(())
}

/// The config a save re-reads (CC `config.ts:1216` `getConfig`). A value
/// that is no object is CC's spread of nothing and reads as the defaults; an
/// object parses once its untyped paths are set aside, so one failing anyway
/// is not saved as the defaults over every known key of the file.
fn reread_config_for_save(original_disk_value: &serde_json::Value) -> Option<GlobalConfig> {
    match merge_disk_config_with_official_defaults(original_disk_value.clone()) {
        Ok(config) => Some(config),
        Err(error) if original_disk_value.is_object() => {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Global config save skipped: its re-read failed: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            None
        }
        Err(_) => Some(create_official_default_global_config()),
    }
}

/// CC's `mergeFn(currentConfig)` then the default filter (`config.ts:1227-
/// 1239`): the update applied to the config the save re-read, and the value
/// it writes; `None` when the update changed nothing, as CC writes nothing
/// when its updater returns `current` itself (`:1230-1233`).
fn updated_config_value(
    original_disk_value: &serde_json::Value,
    current_config: &mut GlobalConfig,
    kind: SaveKind,
    updater: &mut impl FnMut(&mut GlobalConfig),
) -> anyhow::Result<Option<serde_json::Value>> {
    let before_config = current_config.clone();
    updater(current_config);
    if kind == SaveKind::Global {
        current_config.projects = before_config.projects.clone();
    }
    let before = ConfigForms::of(&before_config)?;
    let after = ConfigForms::of(current_config)?;
    if before.typed == after.typed && before.disk == after.disk {
        return Ok(None);
    }

    let mut output_value = merge_changes_into_disk_value(original_disk_value, &before, &after);
    if kind == SaveKind::Global {
        remove_project_history_from_value(&mut output_value);
        for project in current_config.projects.values_mut() {
            project.other_project_fields.remove("history");
        }
    }
    remove_default_values(&mut output_value)?;
    Ok(Some(output_value))
}

/// Cometix-specific deviation, no CC counterpart: earlier builds of the port
/// locked the global config with a FILE at `<file>.lock` holding
/// `pid=<pid> created_at=<ms>`, which a crash left behind for good. To
/// proper-lockfile — CC's and the port's — a file there is a lock that never
/// goes (fresh, `ELOCKED`; stale, `rmdir` fails with `ENOTDIR`), so every
/// save, CC's on a shared file too, would take the unlocked fallback. Such a
/// file is removed once it is past proper-lockfile's 10 s staleness — as
/// proper-lockfile takes over a lock nobody refreshes, an old build saving
/// for under that keeps its own. Only a regular file (not a link, not a
/// directory — CC's lock — nor a FIFO) of that one line is touched. The
/// check and the removal go by path, so another old build creating a fresh
/// file in between could lose it; new builds and CC never use such a file.
fn remove_old_build_lock_file(lockfile_path: &Path) {
    // "pid=" + a u32 + " created_at=" + a u128 + "\n".
    const MAX_OLD_BUILD_LOCK_LEN: u64 = 128;
    let Ok(metadata) = fs::symlink_metadata(lockfile_path) else {
        return;
    };
    if !metadata.is_file() || metadata.len() > MAX_OLD_BUILD_LOCK_LEN {
        return;
    }
    let stale = metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age.as_secs_f64() * 1000.0 > crate::utils::lockfile::DEFAULT_STALE_MS);
    if !stale {
        return;
    }
    let Ok(content) = fs::read_to_string(lockfile_path) else {
        return;
    };
    if is_old_build_lock_content(&content) && fs::remove_file(lockfile_path).is_ok() {
        crate::utils::debug::log_for_debugging(&format!(
            "Removed an earlier build's config lock file {}",
            lockfile_path.display()
        ));
    }
}

/// What earlier builds wrote into their lock file:
/// `writeln!("pid={} created_at={}")`.
fn is_old_build_lock_content(content: &str) -> bool {
    let all_digits =
        |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    content
        .strip_suffix('\n')
        .and_then(|line| line.strip_prefix("pid="))
        .and_then(|rest| rest.split_once(" created_at="))
        .is_some_and(|(pid, created_at)| all_digits(pid) && all_digits(created_at))
}

/// The `tengu_config_stale_write` metadata (CC `:1188-1211`): the file's
/// stats now against those of its last read, when they differ. The port's
/// mtimes are whole milliseconds, where CC's `mtimeMs` keeps the fraction.
fn stale_write_event(
    last_read: ConfigFileStats,
    current: ConfigFileStats,
) -> Option<serde_json::Value> {
    (current != last_read).then(|| {
        serde_json::json!({
            "read_mtime": last_read.mtime_ms as u64,
            "write_mtime": current.mtime_ms as u64,
            "read_size": last_read.size,
            "write_size": current.size,
        })
    })
}

/// Maps to: the unlocked fallback of CC `saveGlobalConfig` (`:834-865`) and
/// `saveCurrentProjectConfig` (`:1665-1690`), which `kind` names in the
/// log, with `saveConfig` (`:1116-1145`): the file read again, nothing written
/// when that would lose the cached auth state, the update, and the write — no
/// backup and no stale check.
fn save_config_without_lock(
    path: &Path,
    cached: &GlobalConfig,
    kind: SaveKind,
    mut updater: impl FnMut(&mut GlobalConfig),
) -> anyhow::Result<()> {
    // Fall back to non-locked version on error. This fallback is a race
    // window: if another process is mid-write (or the file got truncated),
    // getConfig returns defaults. Refuse to write those over a good cached
    // config to avoid wiping auth. See GH #3117.
    let original_disk_value = read_global_config_value_or_default(path);
    let Some(mut current_config) = reread_config_for_save(&original_disk_value) else {
        return Ok(());
    };
    if would_lose_auth_state(cached, &current_config) {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "{} fallback: re-read config is missing auth that cache has; refusing to write. See GH #3117.",
                kind.caller()
            ),
            crate::utils::debug::DebugLogLevel::Error,
        );
        crate::services::analytics::log_event(
            "tengu_config_auth_loss_prevented",
            serde_json::json!({}),
        );
        return Ok(());
    }
    let Some(output_value) = updated_config_value(
        &original_disk_value,
        &mut current_config,
        kind,
        &mut updater,
    )?
    else {
        return Ok(());
    };
    if output_value == original_disk_value {
        write_through_global_config_cache(path, current_config);
        return Ok(());
    }
    write_config_value(path, &output_value)?;
    write_through_global_config_cache(path, current_config);
    Ok(())
}

/// Maps to CC `config.ts:1311-1319`: `writeFileSyncAndFlush_DEPRECATED` with
/// `mode: 0o600`, which applies to a new file only. Its temp file renamed
/// over the config means a read on another thread sees the old file or the
/// new one; only its direct-write fallback, taken when the rename fails,
/// truncates in place, as CC's does.
fn write_config_value(path: &Path, value: &serde_json::Value) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(value)?;
    crate::utils::file::write_file_sync_and_flush_deprecated(path, json.as_bytes(), Some(0o600))?;

    // DEVIATION(SAFETY): CC leaves an existing file's mode as it was; the
    // file can hold `primaryApiKey` and the OAuth account, so every write
    // takes the group and other bits off it, leaving the owner's as they are.
    #[cfg(unix)]
    if let Ok(metadata) = fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode();
        if mode & 0o077 != 0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & !0o077));
        }
    }

    GLOBAL_CONFIG_WRITE_COUNT.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn would_lose_auth_state(cached: &GlobalConfig, fresh: &GlobalConfig) -> bool {
    let lost_oauth = cached.oauth_account.is_some() && fresh.oauth_account.is_none();
    let lost_onboarding = cached.has_completed_onboarding == Some(true)
        && fresh.has_completed_onboarding != Some(true);
    lost_oauth || lost_onboarding
}

#[cfg(test)]
thread_local! {
    /// Maps to: CC `config.ts` `TEST_GLOBAL_CONFIG_FOR_TESTING` — test-only
    /// override returned by `getGlobalConfig()` under NODE_ENV=test so component
    /// harnesses can inject a custom global config without touching disk.
    /// Thread-local because Rust tests run in parallel.
    static TEST_GLOBAL_CONFIG: std::cell::RefCell<Option<GlobalConfig>> =
        const { std::cell::RefCell::new(None) };
}

/// Also drops the memoized `getApiKeyFromConfigOrMacOSKeychain` result, which
/// was read from the config being replaced (a test-only clear).
#[cfg(test)]
pub fn set_test_global_config(config: Option<GlobalConfig>) {
    TEST_GLOBAL_CONFIG.with(|cell| *cell.borrow_mut() = config);
    crate::utils::auth::clear_api_key_from_config_or_macos_keychain_cache();
}

/// Atomically replaces the thread-local test override and returns its previous
/// value so global-config tests can restore nested state with RAII. Drops the
/// API key memo, as [`set_test_global_config`] does.
#[cfg(test)]
pub fn replace_test_global_config(config: Option<GlobalConfig>) -> Option<GlobalConfig> {
    let previous =
        TEST_GLOBAL_CONFIG.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), config));
    crate::utils::auth::clear_api_key_from_config_or_macos_keychain_cache();
    previous
}

pub fn load_global_config() -> GlobalConfig {
    #[cfg(test)]
    {
        if let Some(config) = TEST_GLOBAL_CONFIG.with(|cell| cell.borrow().clone()) {
            return config;
        }
    }
    let path = crate::utils::env::get_global_claude_file();

    // Claude Code keeps the normal read path as a pure memory hit after the
    // startup load. A background freshness watcher refreshes external writes.
    // In tests, keep the stat guard so individual cases can mutate temp config
    // files without coordinating with a background thread.
    if !cfg!(test) {
        if let Some(config) = read_cached_global_config(&path, None) {
            return config;
        }
    }

    let read_from = global_config_cache_generation();
    let stats = read_config_file_stats(&path);
    if let Some(config) = read_cached_global_config(&path, stats) {
        return config;
    }

    CONFIG_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    let config = match read_global_config_value(&path).and_then(load_global_config_from_value) {
        Ok(config) => config,
        Err(error) => {
            if path.exists() {
                tracing::warn!("Failed to parse {}: {}", path.display(), error);
                if let Ok(content) = fs::read_to_string(&path) {
                    backup_corrupted_config(&path, &content, &error.to_string());
                }
            }
            create_official_default_global_config()
        }
    };
    if !cache_global_config(path.clone(), config.clone(), stats, read_from) {
        // A save or another read landed while this one read the file; what
        // it cached is at least as new.
        if let Some(newer) = read_cached_global_config(&path, None) {
            return newer;
        }
    }
    start_global_config_freshness_watcher();
    config
}

/// Maps to: CC `enableConfigs` (`config.ts:1334-1356`): the global config
/// must parse; a value that is no object reads as the defaults. As CC, the
/// result is not kept: the first read caches it and starts the freshness
/// watcher.
///
/// Deviation: a file that cannot be read, or is not UTF-8, fails here too,
/// where CC reads on with the defaults, which a later save could write over
/// it.
pub fn enable_configs() -> anyhow::Result<()> {
    let path = crate::utils::env::get_global_claude_file();
    if path.exists() {
        read_global_config_value(&path)?;
    }
    CONFIG_READING_ALLOWED.store(true, Ordering::Relaxed);
    Ok(())
}

pub fn configs_are_enabled() -> bool {
    CONFIG_READING_ALLOWED.load(Ordering::Relaxed)
}

pub fn clear_global_config_cache_for_testing() {
    if let Ok(mut cache) = GLOBAL_CONFIG_CACHE.write() {
        *cache = None;
        GLOBAL_CONFIG_CACHE_GENERATION.fetch_add(1, Ordering::SeqCst);
    }
    remember_last_read_file_stats(None);
    CONFIG_CACHE_HITS.store(0, Ordering::Relaxed);
    CONFIG_CACHE_MISSES.store(0, Ordering::Relaxed);
}

/// Maps to: CC `utils/config.ts:797-866` `saveGlobalConfig`. The updater is
/// CC's `(current) => GlobalConfig`, which may run twice: once in the locked
/// save and again in the fallback, over the config read again.
pub fn save_global_config(updater: impl FnMut(&mut GlobalConfig)) -> anyhow::Result<()> {
    save_global_config_as(SaveKind::Global, updater)
}

/// Which of CC's two saves runs: they differ in the name the fallback logs
/// and in what they write under `projects`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveKind {
    /// CC `saveGlobalConfig` (`config.ts:797-866`) writes
    /// `projects: removeProjectHistory(current.projects)` (`:822-823`,
    /// `:861`): the projects the save read, history removed, whatever the
    /// update did to them.
    Global,
    /// CC `saveCurrentProjectConfig` (`:1625-1698`) spreads the projects it
    /// read, history and all, with the current one updated (`:1652-1658`).
    CurrentProject,
}

impl SaveKind {
    fn caller(self) -> &'static str {
        match self {
            SaveKind::Global => "saveGlobalConfig",
            SaveKind::CurrentProject => "saveCurrentProjectConfig",
        }
    }
}

/// `saveGlobalConfig`'s shape, which `saveCurrentProjectConfig` repeats
/// (`:1625-1698`) with its own name in the fallback's log: the locked save
/// ([`save_config_with_lock`]), and when that fails — a held lock, a file not
/// created yet, a write that fails after the update — the error logged and
/// the unlocked one ([`save_config_without_lock`]), which reads the file
/// again and runs the updater over it again (`:834-865`).
fn save_global_config_as(
    kind: SaveKind,
    updater: impl FnMut(&mut GlobalConfig),
) -> anyhow::Result<()> {
    if !is_write_enabled() {
        tracing::info!(
            "[DRY_RUN] save_global_config: writes are disabled (set COMETIX_WRITE_ENABLED=1 to enable)"
        );
        return Ok(());
    }

    let path = crate::utils::env::get_global_claude_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let _section = enter_save_section();
    let cached_config = load_global_config();
    save_global_config_from(&path, &cached_config, kind, updater)
}

/// Rust-only (PORTING.md A7): CC's save is one synchronous section of a
/// single-threaded process, so two saves of one process never interleave,
/// and its lock only ever meets another process's. The port saves from
/// several threads (the UI, the process runtime, query actors): without this,
/// the second of two concurrent saves would meet the first's lock directory,
/// take the unlocked fallback and be written over — one update lost. Held
/// from the cached snapshot to the end of the save. A save re-entered on the
/// thread holding it does not wait: it meets the held lock as a nested save
/// of CC's would (`ELOCKED`, the fallback).
static SAVE_SECTION: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    static IN_SAVE_SECTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct SaveSection {
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for SaveSection {
    fn drop(&mut self) {
        IN_SAVE_SECTION.with(|held| held.set(false));
    }
}

fn enter_save_section() -> Option<SaveSection> {
    if IN_SAVE_SECTION.with(std::cell::Cell::get) {
        return None;
    }
    let guard = match SAVE_SECTION.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            #[cfg(test)]
            if let Some(waiting) = SAVE_SECTION_WAITING_FOR_TEST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
            {
                let _ = waiting.send(());
            }
            SAVE_SECTION
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    };
    IN_SAVE_SECTION.with(|held| held.set(true));
    Some(SaveSection { _guard: guard })
}

/// Told when a save starts waiting for another's section, so a test can
/// order two threads' saves by that event.
#[cfg(test)]
static SAVE_SECTION_WAITING_FOR_TEST: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

/// [`save_global_config_as`] past the cached config it compares with.
fn save_global_config_from(
    path: &Path,
    cached_config: &GlobalConfig,
    kind: SaveKind,
    mut updater: impl FnMut(&mut GlobalConfig),
) -> anyhow::Result<()> {
    let error = match save_config_with_lock(path, cached_config, kind, &mut updater) {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    crate::utils::debug::log_for_debugging_with_level(
        &format!(
            "Failed to save config with lock: {}",
            crate::utils::errors::js_error_string(&error)
        ),
        crate::utils::debug::DebugLogLevel::Error,
    );
    save_config_without_lock(path, cached_config, kind, updater)
}

/// Fails the next locked save's write after its update, once, so a test
/// can see the fallback run the update again.
#[cfg(test)]
static FAIL_NEXT_LOCKED_WRITE_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Maps to CC `utils/config.ts:1602-1623` `getCurrentProjectConfig`.
pub fn get_current_project_config() -> ProjectConfig {
    let config = load_global_config();
    let key = get_project_path_for_config();
    config.projects.get(&key).cloned().unwrap_or_default()
}

/// Maps to CC `utils/config.ts:1625-1698` `saveCurrentProjectConfig`.
pub fn save_current_project_config(
    mut updater: impl FnMut(&mut ProjectConfig),
) -> anyhow::Result<()> {
    let key = get_project_path_for_config();

    save_global_config_as(SaveKind::CurrentProject, |config| {
        let existed = config.projects.contains_key(&key);
        let project = config.projects.entry(key.clone()).or_default();
        updater(project);
        // CC `:1645-1651`: `DEFAULT_PROJECT_CONFIG` the updater returns as it
        // is writes nothing — no default entry for a project not saved yet.
        if !existed
            && config.projects.get(&key).is_some_and(|project| {
                serde_json::to_value(project).ok()
                    == serde_json::to_value(ProjectConfig::default()).ok()
            })
        {
            config.projects.remove(&key);
        }
    })
}

pub fn get_global_config_write_count() -> u64 {
    GLOBAL_CONFIG_WRITE_COUNT.load(Ordering::Relaxed)
}

/// Maps to: CC `utils/config.ts:1763` `randomBytes(32).toString('hex')` —
/// 64 lowercase hex chars. Two UUID `simple()` strings are the same width.
fn generate_official_user_id() -> String {
    let first_half = uuid::Uuid::new_v4().simple().to_string();
    let second_half = uuid::Uuid::new_v4().simple().to_string();
    format!("{first_half}{second_half}")
}

/// Maps to: CC `utils/config.ts:1757-1766` `getOrCreateUserID`.
///
/// Returns the persisted `~/.claude.json` `userID`, minting one on first use.
/// `getAPIMetadata` (`services/api/claude.ts:522`) puts this in
/// `metadata.user_id.device_id`; a new value on every request is treated as a
/// new user by any gateway that keys on `user_id`.
pub fn get_or_create_user_id() -> String {
    let config = load_global_config();
    // CC `config.ts:1759` `if (config.userID)`: an empty id is minted anew.
    if let Some(id) = config.user_id.filter(|id| !id.is_empty()) {
        return id;
    }

    let new_id = generate_official_user_id();
    let persisted = new_id.clone();
    let _ = save_global_config(|config| {
        config.user_id = Some(persisted.clone());
    });
    // CC `saveGlobalConfig` always write-throughs the in-memory config
    // (test: `TEST_GLOBAL_CONFIG_FOR_TESTING`; prod: `globalConfigCache`).
    // The port's disk write can be gated; the minted id must still be the
    // value the next `getOrCreateUserID` / `getAPIMetadata` call sees.
    pin_created_user_id(&new_id);
    new_id
}

fn pin_created_user_id(user_id: &str) {
    #[cfg(test)]
    {
        let updated_override = TEST_GLOBAL_CONFIG.with(|cell| {
            if let Some(config) = cell.borrow_mut().as_mut() {
                if config.user_id.as_deref().is_none_or(str::is_empty) {
                    config.user_id = Some(user_id.to_string());
                }
                true
            } else {
                false
            }
        });
        if updated_override {
            return;
        }
    }
    let mut config = load_global_config();
    if config.user_id.as_deref() == Some(user_id) {
        return;
    }
    config.user_id = Some(user_id.to_string());
    write_through_global_config_cache(&crate::utils::env::get_global_claude_file(), config);
}

pub fn record_first_start_time() {
    let config = load_global_config();
    if config.first_start_time.is_some() {
        return;
    }
    let first_start_time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let _ = save_global_config(|c| {
        if c.first_start_time.is_none() {
            c.first_start_time = Some(first_start_time.clone());
        }
    });
}

/// The gate `save_global_config` writes under (see `is_write_enabled`), for
/// callers that skip work a dry run would throw away. An `is_env_truthy`
/// check here kept production from writing at all, as it once did for every
/// `saveGlobalConfig`.
pub fn is_config_write_enabled() -> bool {
    crate::utils::env_utils::is_cometix_write_enabled()
}

fn is_write_enabled() -> bool {
    // Same gate as session persistence (`PORTING.md`): production writes
    // unless `COMETIX_WRITE_ENABLED=0`; tests must opt in. The previous
    // `is_env_truthy` check made every production `saveGlobalConfig` a
    // no-op, so `getOrCreateUserID` minted a new `device_id` per request.
    crate::utils::env_utils::is_cometix_write_enabled()
}

/// Maps to: CC `config.ts:1710-1715` `shouldSkipPluginAutoupdate`.
pub fn should_skip_plugin_autoupdate() -> bool {
    is_auto_updater_disabled()
        && !crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("FORCE_AUTOUPDATE_PLUGINS").as_deref(),
        )
}

/// Maps to: CC `config.ts:1717-1720` `AutoUpdaterDisabledReason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoUpdaterDisabledReason {
    Development,
    Env { env_var: String },
    Config,
}

/// Maps to: CC `config.ts:1722-1733` `formatAutoUpdaterDisabledReason`.
pub fn format_auto_updater_disabled_reason(reason: &AutoUpdaterDisabledReason) -> String {
    match reason {
        AutoUpdaterDisabledReason::Development => "development build".to_string(),
        AutoUpdaterDisabledReason::Env { env_var } => format!("{env_var} set"),
        AutoUpdaterDisabledReason::Config => "config".to_string(),
    }
}

/// `@cometix offset:` `process.env.NODE_ENV === 'development'` where CC
/// decides installation and updates by it: the auto-updater's disabled
/// reason (`config.ts:1736`), and `doctorDiagnostic`'s installation type and
/// path (`doctorDiagnostic.ts:87`, `:151`). CC's bundle defines
/// `process.env.NODE_ENV` as "production" (`scripts/build.ts:155-157`), so
/// what it ships folds these away; nothing publishes builds of this port, so
/// every build takes them, as CC run from its source does. With the disabled
/// reason come its readers: the auto-update channel row reads `disabled`,
/// and `/plugin`'s marketplace screen offers no auto-update toggle
/// (`shouldSkipPluginAutoupdate`). Every other development branch CC has
/// (the desktop deep link's development protocol, `getNodeEnv`, analytics,
/// slow operations, warnings, the reconciler) stays folded.
///
/// The test build stands for CC's `NODE_ENV === 'test'`, where
/// `=== 'development'` is false, so its tests (the auto-update channel rows
/// among them) run the branches CC ships.
pub(crate) const INSTALLATION_IS_DEVELOPMENT_BUILD: bool = !cfg!(test);

/// Maps to: CC `config.ts:1735-1755` `getAutoUpdaterDisabledReason`.
pub fn get_auto_updater_disabled_reason() -> Option<AutoUpdaterDisabledReason> {
    if INSTALLATION_IS_DEVELOPMENT_BUILD {
        return Some(AutoUpdaterDisabledReason::Development);
    }
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_AUTOUPDATER").as_deref(),
    ) {
        return Some(AutoUpdaterDisabledReason::Env {
            env_var: "DISABLE_AUTOUPDATER".to_string(),
        });
    }
    if let Some(env_var) = crate::utils::privacy_level::get_essential_traffic_only_reason() {
        return Some(AutoUpdaterDisabledReason::Env {
            env_var: env_var.to_string(),
        });
    }
    let config = load_global_config();
    if config.auto_updates == Some(false)
        && (config.install_method.as_deref() != Some("native")
            || config.auto_updates_protected_for_native != Some(true))
    {
        return Some(AutoUpdaterDisabledReason::Config);
    }
    None
}

/// Maps to: CC `config.ts:1700-1702` `isAutoUpdaterDisabled`.
pub fn is_auto_updater_disabled() -> bool {
    get_auto_updater_disabled_reason().is_some()
}

pub fn get_remote_control_at_startup() -> bool {
    load_global_config()
        .remote_control_at_startup
        .unwrap_or(false)
}

/// Maps to: CC `findMostRecentBackup` (`config.ts:1372-1419`): in the backup
/// directory, then beside the file, where the oldest form has no timestamp.
pub fn find_most_recent_backup(file: &Path) -> Option<PathBuf> {
    let prefix = format!("{}.backup.", file.file_name()?.to_string_lossy());
    let most_recent = |dir: &Path| {
        fs::read_dir(dir)
            .ok()?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .max_by_key(|entry| entry.file_name())
            .map(|entry| entry.path())
    };
    if let Some(backup) = most_recent(&get_config_backup_dir()) {
        return Some(backup);
    }
    let file_dir = file.parent()?;
    fs::read_dir(file_dir).ok()?;
    most_recent(file_dir).or_else(|| {
        let mut legacy = file.as_os_str().to_owned();
        legacy.push(".backup");
        Some(PathBuf::from(legacy)).filter(|legacy| legacy.exists())
    })
}

// ════════════════════════════════════════════════════════════
// ════════════════════════════════════════════════════════════

/// The parent walk of CC `utils/config.ts:723-739` and `:751-756`: from
/// `normalizePathForConfigKey(start)` up through
/// `normalizePathForConfigKey(resolve(currentPath, '..'))` until the root.
fn has_trust_dialog_accepted_for_path(config: &GlobalConfig, start: &Path) -> bool {
    use crate::utils::fs_operations::path::SugarPath;
    let mut current = crate::utils::path::normalize_path_for_config_key(&start.to_string_lossy());
    loop {
        if config
            .projects
            .get(&current)
            .is_some_and(|project| project.has_trust_dialog_accepted == Some(true))
        {
            return true;
        }
        let parent = Path::new(&current)
            .join("..")
            .try_absolutize()
            .map(|path| path.into_owned())
            .unwrap_or_else(|_| Path::new(&current).to_path_buf());
        let parent = crate::utils::path::normalize_path_for_config_key(&parent.to_string_lossy());
        if parent == current {
            return false;
        }
        current = parent;
    }
}

/// Maps to CC `utils/config.ts:749-757` `isPathTrusted`: the walk starts at
/// `resolve(dir)` and ignores session trust and the memoized project path.
pub fn is_path_trusted(path: &Path) -> bool {
    use crate::utils::fs_operations::path::SugarPath;
    let config = load_global_config();
    let resolved = path
        .try_absolutize()
        .map(|path| path.into_owned())
        .unwrap_or_else(|_| path.to_path_buf());
    has_trust_dialog_accepted_for_path(&config, &resolved)
}

pub fn reset_trust_dialog_accepted_cache_for_testing() {
    TRUST_DIALOG_ACCEPTED_CACHE.store(false, Ordering::Relaxed);
}

pub fn check_has_trust_dialog_accepted() -> bool {
    // Maps to: CC `utils/config.ts#computeTrustDialogAccepted` — session trust
    // covers home-dir accept (memory only); then project path / parent walk.
    if crate::bootstrap::state::get_session_trust_accepted() {
        TRUST_DIALOG_ACCEPTED_CACHE.store(true, Ordering::Relaxed);
        return true;
    }
    if TRUST_DIALOG_ACCEPTED_CACHE.load(Ordering::Relaxed) {
        return true;
    }
    let config = load_global_config();
    // CC `:713-720`: the key trust is saved under (`getProjectPathForConfig`)
    // is looked up on its own; the parent walk starts from `getCwd()`.
    let accepted = config
        .projects
        .get(&get_project_path_for_config())
        .is_some_and(|project| project.has_trust_dialog_accepted == Some(true))
        || has_trust_dialog_accepted_for_path(&config, &crate::utils::cwd::get_cwd());
    if accepted {
        TRUST_DIALOG_ACCEPTED_CACHE.store(true, Ordering::Relaxed);
    }
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::fs;

    fn unique_temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("cometix-config-{name}-{}", uuid::Uuid::new_v4()))
    }

    /// CC `utils/managedEnv.ts#applyConfigEnvironmentVariables` feeds
    /// `getGlobalConfig().env` through `Object.assign(process.env, ...)`; the
    /// Node v24 own-key oracle is recorded in process-env-carrier.md §1.2.
    #[test]
    fn global_config_env_order_matches_official_object_assign_input() {
        let config: GlobalConfig = serde_json::from_str(
            r#"{"env":{"1\u0000tail":"malformed","2":"two","SECOND":"2","1":"one","FIRST":"1"}}"#,
        )
        .unwrap();
        assert_eq!(
            config
                .env
                .as_ref()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["1", "2", "1\0tail", "SECOND", "FIRST"]
        );
        assert_eq!(
            serde_json::to_value(&config).unwrap()["env"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["1", "2", "1\0tail", "SECOND", "FIRST"]
        );
    }

    #[test]
    fn global_config_deserializes_official_btw_use_count_for_spinner_tips() {
        let config: GlobalConfig = serde_json::from_str(r#"{"btwUseCount": 2}"#)
            .expect("global config should deserialize");

        assert_eq!(config.btw_use_count, Some(2));
    }

    #[test]
    fn global_config_reads_official_message_idle_notification_threshold() {
        let config: GlobalConfig =
            serde_json::from_str(r#"{"messageIdleNotifThresholdMs": 120000}"#)
                .expect("global config should deserialize");

        assert_eq!(config.message_idle_notif_threshold_ms(), 120_000);
        assert_eq!(
            GlobalConfig::default().message_idle_notif_threshold_ms(),
            DEFAULT_MESSAGE_IDLE_NOTIF_THRESHOLD_MS
        );
    }

    #[test]
    fn global_config_deserializes_official_permission_explainer_enabled() {
        let disabled: GlobalConfig =
            serde_json::from_str(r#"{"permissionExplainerEnabled": false}"#)
                .expect("global config should deserialize");
        assert_eq!(disabled.permission_explainer_enabled, Some(false));

        let defaulted: GlobalConfig =
            serde_json::from_str(r#"{}"#).expect("global config should deserialize");
        assert_eq!(defaulted.permission_explainer_enabled, None);
    }

    #[test]
    fn merge_fills_absent_display_pref_keys_with_ruled_factory_true() {
        // Pins the ruled default (v3, 2026-08-01) at the live merge path:
        // a disk config without the Cometix display-pref keys must load with
        // both effective true (factory-authoritative, CC {...DEFAULT, ...disk}
        // spread shape). Explicit disk values must still win.
        let merged = load_global_config_from_value(serde_json::json!({}))
            .expect("empty disk config should merge with factory defaults");
        assert_eq!(merged.expand_thinking, Some(true));
        assert_eq!(merged.expand_collapsed_read_search, Some(true));

        let overridden = load_global_config_from_value(serde_json::json!({
            "expandThinking": false,
            "expandCollapsedReadSearch": false,
        }))
        .expect("disk overrides should merge");
        assert_eq!(overridden.expand_thinking, Some(false));
        assert_eq!(overridden.expand_collapsed_read_search, Some(false));
    }

    #[test]
    fn global_config_deserializes_official_teammate_model_tristate() {
        let missing: GlobalConfig =
            serde_json::from_str(r#"{}"#).expect("global config should deserialize");
        assert_eq!(missing.teammate_default_model, None);

        let inherits_leader: GlobalConfig =
            serde_json::from_str(r#"{"teammateDefaultModel": null}"#)
                .expect("global config should deserialize");
        assert_eq!(inherits_leader.teammate_default_model, Some(None));

        let configured: GlobalConfig = serde_json::from_str(r#"{"teammateDefaultModel": "haiku"}"#)
            .expect("global config should deserialize");
        assert_eq!(
            configured.teammate_default_model,
            Some(Some("haiku".to_string()))
        );
    }

    /// Maps to: CC `utils/config.ts:549-551` — `string | null | undefined`,
    /// with the `null`/`undefined` split consumed at
    /// `utils/model/check1mAccess.ts:14-20`. JSON renders `undefined` as an
    /// absent key and `null` as a present one, so the disk round-trip has to
    /// preserve presence, not just value.
    #[test]
    fn global_config_round_trips_official_extra_usage_reason_tristate() {
        let missing: GlobalConfig =
            serde_json::from_str(r#"{}"#).expect("global config should deserialize");
        assert_eq!(
            missing.cached_extra_usage_disabled_reason,
            CachedExtraUsageDisabledReason::Uncached
        );

        let enabled: GlobalConfig =
            serde_json::from_str(r#"{"cachedExtraUsageDisabledReason": null}"#)
                .expect("global config should deserialize");
        assert_eq!(
            enabled.cached_extra_usage_disabled_reason,
            CachedExtraUsageDisabledReason::Enabled
        );

        let disabled: GlobalConfig =
            serde_json::from_str(r#"{"cachedExtraUsageDisabledReason": "out_of_credits"}"#)
                .expect("global config should deserialize");
        assert_eq!(
            disabled.cached_extra_usage_disabled_reason,
            CachedExtraUsageDisabledReason::Disabled("out_of_credits".to_string())
        );

        // The save filter strips nulls, so `Enabled` survives only because it
        // is re-inserted; `Uncached` must stay absent.
        let uncached_disk = global_config_disk_value(&GlobalConfig {
            cached_extra_usage_disabled_reason: CachedExtraUsageDisabledReason::Uncached,
            ..Default::default()
        })
        .expect("disk value");
        assert!(
            uncached_disk
                .get("cachedExtraUsageDisabledReason")
                .is_none()
        );

        for state in [
            CachedExtraUsageDisabledReason::Enabled,
            CachedExtraUsageDisabledReason::Disabled("out_of_credits".to_string()),
        ] {
            let disk = global_config_disk_value(&GlobalConfig {
                cached_extra_usage_disabled_reason: state.clone(),
                ..Default::default()
            })
            .expect("disk value");
            let reloaded =
                merge_disk_config_with_official_defaults(disk).expect("disk value should reload");
            assert_eq!(reloaded.cached_extra_usage_disabled_reason, state);
        }
    }

    #[test]
    fn global_config_deserializes_official_tips_history_map_readonly() {
        let config: GlobalConfig = serde_json::from_str(
            r#"{"numStartups": 9, "tipsHistory": {"custom-tip-0": 2, "custom-tip-1": 8}}"#,
        )
        .expect("global config should deserialize");

        let history = config.tips_history.expect("tips history");
        assert_eq!(history.get("custom-tip-0"), Some(&2));
        assert_eq!(history.get("custom-tip-1"), Some(&8));
    }

    #[test]
    fn global_config_ignores_legacy_array_tips_history_without_parse_failure() {
        let config: GlobalConfig = serde_json::from_str(r#"{"tipsHistory": ["legacy"]}"#)
            .expect("global config should deserialize");

        assert!(config.tips_history.is_none());
    }

    #[test]
    fn custom_api_key_status_matches_official_truncated_response_lists() {
        let mut config = GlobalConfig::default();
        let truncated = crate::utils::auth_portable::normalize_api_key_for_config(
            "sk-ant-abcdefghijklmnopqrstuvwxyz",
        );
        assert_eq!(truncated, "ghijklmnopqrstuvwxyz");
        let status = |config: &GlobalConfig| {
            let previous = replace_test_global_config(Some(config.clone()));
            let status = get_custom_api_key_status(&truncated);
            replace_test_global_config(previous);
            status
        };
        assert_eq!(status(&config), CustomApiKeyStatus::New);

        config.custom_api_key_responses = Some(CustomApiKeyResponses {
            approved: Some(vec![truncated.clone()]),
            rejected: None,
        });
        assert_eq!(status(&config), CustomApiKeyStatus::Approved);

        config.custom_api_key_responses = Some(CustomApiKeyResponses {
            approved: None,
            rejected: Some(vec![truncated.clone()]),
        });
        assert_eq!(status(&config), CustomApiKeyStatus::Rejected);
    }

    #[test]
    fn global_config_deserializes_official_startup_dialog_tracking_fields() {
        let config: GlobalConfig = serde_json::from_str(
            r#"{
                "remoteDialogSeen": true,
                "desktopUpsellSeenCount": 2,
                "desktopUpsellDismissed": true,
                "hasCompletedClaudeInChromeOnboarding": true,
                "claudeInChromeDefaultEnabled": false
            }"#,
        )
        .expect("global config should deserialize startup dialog tracking fields");

        assert_eq!(config.remote_dialog_seen, Some(true));
        assert_eq!(config.desktop_upsell_seen_count, Some(2));
        assert_eq!(config.desktop_upsell_dismissed, Some(true));
        assert_eq!(config.has_completed_claude_in_chrome_onboarding, Some(true));
        assert_eq!(config.claude_in_chrome_default_enabled, Some(false));
    }

    #[test]
    fn global_config_deserializes_official_growthbook_cache_and_overrides() {
        let config: GlobalConfig = serde_json::from_str(
            r#"{
                "cachedGrowthBookFeatures": {
                    "tengu_prompt_cache_1h_config": {"allowlist": ["repl_main_thread*"]}
                },
                "growthBookOverrides": {
                    "tengu_prompt_cache_1h_config": {"allowlist": ["sdk"]}
                },
                "lastShownEmergencyTip": "old tip",
                "voiceNoticeSeenCount": 2,
                "opus1mMergeNoticeSeenCount": 5
            }"#,
        )
        .expect("global config should deserialize GrowthBook cache fields");

        assert_eq!(
            config
                .cached_growth_book_features
                .as_ref()
                .and_then(|features| {
                    features
                        .get("tengu_prompt_cache_1h_config")
                        .and_then(|value| value.get("allowlist"))
                        .and_then(|value| value.as_array())
                        .map(|values| values.len())
                }),
            Some(1)
        );
        assert_eq!(
            config.growth_book_overrides.as_ref().and_then(|features| {
                features
                    .get("tengu_prompt_cache_1h_config")
                    .and_then(|value| value.get("allowlist"))
                    .and_then(|value| value.as_array())
                    .and_then(|values| values.first())
                    .and_then(|value| value.as_str())
            }),
            Some("sdk")
        );
        assert_eq!(config.last_shown_emergency_tip.as_deref(), Some("old tip"));
        assert_eq!(config.voice_notice_seen_count, Some(2));
        assert_eq!(config.opus_1m_merge_notice_seen_count, Some(5));
    }

    #[test]
    fn project_config_key_is_the_git_root_when_started_in_a_subdirectory() {
        // CC `config.ts:1588-1600`: started in a subdirectory of a repository,
        // the key is the repository root, so its local MCP servers and trust
        // are found. The repository is a bare `.git` directory in the system
        // temp dir, outside this checkout.
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-project-key-{}", uuid::Uuid::new_v4()));
        let repo = root.join("repo");
        let sub = repo.join("packages").join("app");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&sub).unwrap();
        let repo = repo.canonicalize().unwrap();
        let sub = sub.canonicalize().unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at(&sub);

        let key = crate::utils::path::normalize_path_for_config_key(&repo.to_string_lossy());
        assert_eq!(get_project_path_for_config(), key);

        let mut global = GlobalConfig::default();
        let mut project = ProjectConfig::default();
        project.mcp_servers = Some(serde_json::json!({"local-docs": {"command": "docs"}}));
        project.has_trust_dialog_accepted = Some(true);
        global.projects.insert(key, project);
        let previous = replace_test_global_config(Some(global));
        assert!(
            get_current_project_config()
                .mcp_servers
                .is_some_and(|servers| servers.get("local-docs").is_some())
        );
        reset_trust_dialog_accepted_cache_for_testing();
        assert!(check_has_trust_dialog_accepted());
        reset_trust_dialog_accepted_cache_for_testing();
        replace_test_global_config(previous);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn allowed_tools_stored_as_a_string_does_not_fail_the_global_config() {
        // CC `config.ts:1615-1620`: `safeParseJSON(allowedTools) ?? []`.
        let config = load_global_config_from_value(serde_json::json!({
            "projects": {
                "/a": {"allowedTools": "[\"Bash\",\"Read\"]"},
                "/b": {"allowedTools": "not json"},
                "/c": {"allowedTools": ["Edit", 5]},
                "/d": {"allowedTools": null},
                "/e": {"allowedTools": "{\"x\":1}"}
            }
        }))
        .expect("one project's string allowedTools must not fail the whole config");
        let tools = |key: &str| config.projects[key].allowed_tools.clone();
        assert_eq!(tools("/a"), ["Bash", "Read"]);
        assert!(tools("/b").is_empty());
        assert_eq!(tools("/c"), ["Edit"]);
        assert!(tools("/d").is_empty());
        assert!(tools("/e").is_empty());
    }

    #[test]
    fn trust_walk_starts_from_the_current_cwd_and_the_project_key_is_exact() {
        // CC `config.ts:713-741`: `projects[getProjectPathForConfig()]` is read
        // on its own, then the parent walk starts at `getCwd()`. A trusted
        // parent of the project key that is not an ancestor of the cwd does
        // not count.
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-trust-walk-{}", uuid::Uuid::new_v4()));
        let project = root.join("trusted-parent").join("project");
        let elsewhere = root.join("elsewhere").join("cwd");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        let project = project.canonicalize().unwrap();
        let elsewhere = elsewhere.canonicalize().unwrap();
        let _pinned = crate::utils::test_env::PinnedProjectDir::at(&project);
        let _ = get_project_path_for_config();
        crate::bootstrap::state::set_cwd_state(&elsewhere);

        let mut global = GlobalConfig::default();
        let mut trusted = ProjectConfig::default();
        trusted.has_trust_dialog_accepted = Some(true);
        let parent_key = crate::utils::path::normalize_path_for_config_key(
            &project.parent().unwrap().to_string_lossy(),
        );
        global.projects.insert(parent_key, trusted.clone());
        let previous = replace_test_global_config(Some(global.clone()));
        reset_trust_dialog_accepted_cache_for_testing();
        assert!(!check_has_trust_dialog_accepted());

        // A trusted ancestor of the current cwd counts.
        global.projects.insert(
            crate::utils::path::normalize_path_for_config_key(
                &elsewhere.parent().unwrap().to_string_lossy(),
            ),
            trusted,
        );
        replace_test_global_config(Some(global));
        reset_trust_dialog_accepted_cache_for_testing();
        assert!(check_has_trust_dialog_accepted());
        reset_trust_dialog_accepted_cache_for_testing();
        replace_test_global_config(previous);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn trust_dialog_acceptance_walks_parent_project_keys_like_official() {
        let mut config = GlobalConfig::default();
        let mut parent = ProjectConfig::default();
        parent.has_trust_dialog_accepted = Some(true);
        config
            .projects
            .insert("/workspace/parent".to_string(), parent);

        assert!(has_trust_dialog_accepted_for_path(
            &config,
            std::path::Path::new("/workspace/parent/child/project")
        ));
        assert!(!has_trust_dialog_accepted_for_path(
            &config,
            std::path::Path::new("/workspace/other")
        ));
    }

    #[test]
    fn config_backup_interval_reads_the_timestamp_as_official_number() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("backup-number");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let config = root.join(".claude.json");
        fs::write(&config, "{}").unwrap();
        let backups = get_config_backup_dir();
        fs::create_dir_all(&backups).unwrap();

        // `Date.now() - Number("Infinity")` is below the interval: no backup.
        fs::write(backups.join(".claude.json.backup.Infinity"), "{}").unwrap();
        create_config_backup(&config);
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);

        // NaN backs up (and "x" still sorts above the new numeric name).
        fs::remove_file(backups.join(".claude.json.backup.Infinity")).unwrap();
        fs::write(backups.join(".claude.json.backup.x"), "{}").unwrap();
        create_config_backup(&config);
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    /// A config home of the test's own, writes enabled, no thread-local
    /// override and an empty cache.
    struct SaveFixture {
        root: PathBuf,
        file: PathBuf,
        lock: PathBuf,
        previous: Option<GlobalConfig>,
        _guards: [EnvVarGuard; 2],
    }

    impl SaveFixture {
        fn new(name: &str) -> Self {
            let root = unique_temp_dir(name);
            fs::create_dir_all(&root).unwrap();
            let guards = [
                EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
                EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
            ];
            let previous = replace_test_global_config(None);
            clear_global_config_cache_for_testing();
            let file = crate::utils::env::get_global_claude_file();
            let lock = PathBuf::from(format!("{}.lock", file.display()));
            Self {
                root,
                file,
                lock,
                previous,
                _guards: guards,
            }
        }

        fn theme(&self) -> Option<String> {
            let value: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&self.file).unwrap()).unwrap();
            value["theme"].as_str().map(ToOwned::to_owned)
        }

        fn backups(&self) -> usize {
            fs::read_dir(get_config_backup_dir())
                .map(|entries| entries.count())
                .unwrap_or(0)
        }
    }

    impl Drop for SaveFixture {
        fn drop(&mut self) {
            replace_test_global_config(self.previous.take());
            clear_global_config_cache_for_testing();
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn set_theme(theme: &'static str) -> impl FnMut(&mut GlobalConfig) {
        move |config| config.theme = Some(theme.to_string())
    }

    /// CC `config.ts:834-865`: a locked save that fails after its update — a
    /// write that fails — is caught like any other, and the unlocked fallback
    /// reads the file again and runs the update over it again, so the update
    /// lands once, from what is on disk. The port's updater used to be spent
    /// by then, and the save ended with the error.
    #[test]
    fn a_locked_write_that_fails_runs_the_update_again_unlocked() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("failed-write");
        fs::write(&fixture.file, r#"{"theme":"light","numStartups":4}"#).unwrap();

        let mut runs = 0;
        FAIL_NEXT_LOCKED_WRITE_FOR_TEST.store(true, Ordering::SeqCst);
        save_global_config(|config| {
            runs += 1;
            config.num_startups += 1;
        })
        .unwrap();

        assert_eq!(runs, 2, "the fallback runs the update again");
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&fixture.file).unwrap()).unwrap();
        assert_eq!(
            written["numStartups"], 5,
            "the update lands once: {written}"
        );
        assert!(!fixture.lock.exists(), "the locked save released its lock");
        assert!(!FAIL_NEXT_LOCKED_WRITE_FOR_TEST.load(Ordering::SeqCst));
        assert_eq!(
            fixture.backups(),
            1,
            "the locked save backed up before its write failed; the fallback does not"
        );
        assert_eq!(
            load_global_config().num_startups,
            5,
            "the fallback writes the cache through (`:864`)"
        );
    }

    /// CC `config.ts:1169-1177`, `:834-865`: the lock is proper-lockfile's
    /// directory, taken without retries, so one another process holds sends
    /// the save through the unlocked fallback at once — written, without a
    /// backup, the holder's lock left alone. Free, the lock is taken: the
    /// save backs the file up and releases the lock.
    #[test]
    fn a_held_config_lock_sends_the_save_through_the_unlocked_fallback() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("held-lock");
        fs::write(&fixture.file, r#"{"theme":"light"}"#).unwrap();
        fs::create_dir(&fixture.lock).unwrap();

        save_global_config(set_theme("light-ansi")).unwrap();
        assert_eq!(fixture.theme().as_deref(), Some("light-ansi"));
        assert!(fixture.lock.is_dir(), "the holder's lock is not taken");
        assert_eq!(fixture.backups(), 0, "the fallback makes no backup");

        fs::remove_dir(&fixture.lock).unwrap();
        save_global_config(set_theme("light")).unwrap();
        assert_eq!(fixture.theme().as_deref(), Some("light"));
        assert!(!fixture.lock.exists(), "the lock is released");
        assert_eq!(fixture.backups(), 1, "the locked save backs up");
    }

    /// proper-lockfile's 10 s staleness: a lock left by a process that died
    /// is taken over, where the port's old lock file waited 10 s on every save
    /// and then failed. A lock FILE an earlier build left is removed once past
    /// the staleness (a fresh one may be an earlier build saving, and is kept,
    /// the save taking the fallback); a file of any other content is kept.
    #[test]
    fn a_stale_or_foreign_config_lock_does_not_stop_the_save() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("stale-lock");
        fs::write(&fixture.file, r#"{"theme":"light"}"#).unwrap();
        fs::create_dir(&fixture.lock).unwrap();
        let now = current_time_millis() as f64;
        crate::utils::lockfile::set_mtime(&fixture.lock, now - 20_000.0).unwrap();

        save_global_config(set_theme("light-ansi")).unwrap();
        assert_eq!(fixture.theme().as_deref(), Some("light-ansi"));
        assert!(
            !fixture.lock.exists(),
            "the stale lock is taken and released"
        );
        assert_eq!(
            fixture.backups(),
            1,
            "taken over, the save is the locked one"
        );

        for (content, age, removed) in [
            ("pid=1 created_at=0\n", 0.0, false),
            ("not a lock\n", 20_000.0, false),
            ("pid=1 created_at=0\n", 20_000.0, true),
        ] {
            fs::write(&fixture.lock, content).unwrap();
            let now = current_time_millis() as f64;
            crate::utils::lockfile::set_mtime(&fixture.lock, now - age).unwrap();
            // Inside the locked save the lock directory is there; in the
            // fallback the path holds the file still.
            let lock = fixture.lock.clone();
            let locked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = std::sync::Arc::clone(&locked);
            save_global_config(move |config| {
                seen.store(lock.is_dir(), std::sync::atomic::Ordering::SeqCst);
                config.theme = Some("light".to_string());
            })
            .unwrap();
            assert_eq!(
                locked.load(std::sync::atomic::Ordering::SeqCst),
                removed,
                "{content:?}, {age} ms old: the locked save"
            );
            assert_eq!(fixture.theme().as_deref(), Some("light"));
            assert_eq!(
                fixture.lock.is_file(),
                !removed,
                "{content:?}, {age} ms old"
            );
            save_global_config(set_theme("light-ansi")).unwrap();
            assert_eq!(fixture.theme().as_deref(), Some("light-ansi"));
            if !removed {
                fs::remove_file(&fixture.lock).unwrap();
            }
            assert!(!fixture.lock.exists());
        }
    }

    /// Only a regular file is cleared: a link at the lock path, even to a
    /// stale lock file of the old content, stays, and so does its target.
    #[cfg(unix)]
    #[test]
    fn a_link_at_the_config_lock_path_is_not_cleared() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("linked-lock");
        fs::write(&fixture.file, r#"{"theme":"light"}"#).unwrap();
        let target = fixture.root.join("old-lock");
        fs::write(&target, "pid=1 created_at=0\n").unwrap();
        let now = current_time_millis() as f64;
        crate::utils::lockfile::set_mtime(&target, now - 20_000.0).unwrap();
        std::os::unix::fs::symlink(&target, &fixture.lock).unwrap();

        save_global_config(set_theme("light-ansi")).unwrap();
        assert_eq!(fixture.theme().as_deref(), Some("light-ansi"));
        assert!(
            fs::symlink_metadata(&fixture.lock)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(target.is_file());
    }

    /// The content earlier builds wrote: `pid=<digits> created_at=<digits>`
    /// and a newline, nothing else.
    #[test]
    fn only_an_earlier_builds_lock_content_matches() {
        assert!(is_old_build_lock_content(
            "pid=123 created_at=1700000000000\n"
        ));
        for other in [
            "",
            "pid=123 created_at=1700000000000",
            "pid=123 created_at=1700000000000\n\n",
            "pid= created_at=1\n",
            "pid=1 created_at=\n",
            "pid=x created_at=1\n",
            " pid=1 created_at=1\n",
            "pid=1  created_at=1\n",
        ] {
            assert!(!is_old_build_lock_content(other), "{other:?}");
        }
    }

    /// The first save, with no file yet: `lockSync`'s realpath fails, and the
    /// fallback creates the file.
    #[test]
    fn the_first_config_save_creates_the_file() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("first-save");
        assert!(!fixture.file.exists());

        save_global_config(set_theme("light-ansi")).unwrap();
        assert_eq!(fixture.theme().as_deref(), Some("light-ansi"));
        assert!(!fixture.lock.exists());
    }

    /// CC `config.ts:1213-1224`, `:846-853`: re-read without the account or
    /// the onboarding the cache has, neither the locked save nor its fallback
    /// writes, and `tengu_config_auth_loss_prevented` is logged; with nothing
    /// lost, both write.
    #[test]
    fn neither_config_save_writes_over_lost_auth_state() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("auth-loss");
        let on_disk = r#"{"theme":"light"}"#;
        fs::write(&fixture.file, on_disk).unwrap();
        let mut cached = load_global_config();
        cached.oauth_account = Some(AccountInfo {
            email_address: Some("user@example.com".to_string()),
            ..Default::default()
        });
        let refused = || {
            crate::services::analytics::queued_events_for_test()
                .into_iter()
                .filter(|(name, _)| name == "tengu_config_auth_loss_prevented")
                .count()
        };

        for held in [false, true] {
            if held {
                fs::create_dir(&fixture.lock).unwrap();
            }
            let before = refused();
            save_global_config_from(
                &fixture.file,
                &cached,
                SaveKind::Global,
                set_theme("light-ansi"),
            )
            .unwrap();
            assert_eq!(fs::read_to_string(&fixture.file).unwrap(), on_disk);
            assert_eq!(refused(), before + 1, "held: {held}");

            let unchanged = load_global_config();
            save_global_config_from(
                &fixture.file,
                &unchanged,
                SaveKind::Global,
                set_theme("light-ansi"),
            )
            .unwrap();
            assert_eq!(
                fixture.theme().as_deref(),
                Some("light-ansi"),
                "held: {held}"
            );
            assert_eq!(refused(), before + 1);
            fs::write(&fixture.file, on_disk).unwrap();
            clear_global_config_cache_for_testing();
        }

        // The onboarding the cache has completed, re-read as not.
        let mut onboarded = load_global_config();
        onboarded.has_completed_onboarding = Some(true);
        let before = refused();
        save_global_config_from(
            &fixture.file,
            &onboarded,
            SaveKind::Global,
            set_theme("light-ansi"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&fixture.file).unwrap(), on_disk);
        assert_eq!(refused(), before + 1);
    }

    /// The save section (PORTING.md A7): a save starting while another of
    /// the process holds it waits for it, instead of meeting its lock and
    /// writing over it through the fallback — both updates land. The second
    /// save is let through once it waits, or once it has finished.
    #[test]
    fn concurrent_saves_of_one_process_keep_both_updates() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("concurrent");
        fs::write(&fixture.file, r#"{"theme":"light"}"#).unwrap();
        let (waiting_sender, waiting) = std::sync::mpsc::channel::<()>();
        *SAVE_SECTION_WAITING_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(waiting_sender.clone());
        let (inside_sender, inside) = std::sync::mpsc::channel::<()>();
        let (release, released) = std::sync::mpsc::channel::<()>();

        let first = std::thread::spawn(move || {
            save_global_config(move |config| {
                config.theme = Some("light-ansi".to_string());
                inside_sender.send(()).unwrap();
                released.recv().unwrap();
            })
            .unwrap();
        });
        inside.recv().unwrap();
        let second = std::thread::spawn(move || {
            save_global_config(|config| config.num_startups = 7).unwrap();
            let _ = waiting_sender.send(());
        });
        waiting.recv().unwrap();
        release.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
        *SAVE_SECTION_WAITING_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&fixture.file).unwrap()).unwrap();
        assert_eq!(written["theme"], "light-ansi");
        assert_eq!(written["numStartups"], 7);
    }

    /// CC `config.ts:1188-1211`, through a save: unchanged since its last
    /// read, the file logs nothing; changed (a size of its own), it logs
    /// `tengu_config_stale_write` with the read's and the write's stats.
    #[test]
    fn a_save_logs_a_file_changed_since_its_read() {
        let _env = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = SaveFixture::new("stale-write");
        fs::write(&fixture.file, r#"{"theme":"light"}"#).unwrap();
        let stale = || {
            crate::services::analytics::queued_events_for_test()
                .into_iter()
                .filter(|(name, _)| name == "tengu_config_stale_write")
                .map(|(_, metadata)| metadata)
                .collect::<Vec<_>>()
        };

        clear_global_config_cache_for_testing();
        let cached = load_global_config();
        save_global_config_from(
            &fixture.file,
            &cached,
            SaveKind::Global,
            set_theme("light-ansi"),
        )
        .unwrap();
        assert!(stale().is_empty());

        clear_global_config_cache_for_testing();
        let cached = load_global_config();
        let read_size = fs::metadata(&fixture.file).unwrap().len();
        let changed = r#"{"theme":"light-ansi","numStartups":3}"#;
        fs::write(&fixture.file, changed).unwrap();
        save_global_config_from(&fixture.file, &cached, SaveKind::Global, set_theme("light"))
            .unwrap();
        let events = stale();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["read_size"], read_size);
        assert_eq!(events[0]["write_size"], changed.len());
        assert_eq!(fixture.theme().as_deref(), Some("light"));
    }

    /// CC `config.ts:1188-1211`: the stats at the write against those of the
    /// last read.
    #[test]
    fn a_config_file_changed_since_its_read_is_a_stale_write() {
        let read = ConfigFileStats {
            mtime_ms: 1_000,
            size: 10,
        };
        assert_eq!(stale_write_event(read, read), None);
        assert_eq!(
            stale_write_event(
                read,
                ConfigFileStats {
                    mtime_ms: 2_000,
                    size: 10
                }
            ),
            Some(serde_json::json!({
                "read_mtime": 1_000,
                "write_mtime": 2_000,
                "read_size": 10,
                "write_size": 10,
            }))
        );
        assert!(
            stale_write_event(
                read,
                ConfigFileStats {
                    mtime_ms: 1_000,
                    size: 11
                }
            )
            .is_some()
        );
    }

    #[test]
    fn get_or_create_user_id_persists_user_id_to_global_config_like_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("user-id-persist");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let previous = replace_test_global_config(None);
        clear_global_config_cache_for_testing();

        let minted = get_or_create_user_id();
        clear_global_config_cache_for_testing();
        let reloaded = load_global_config();
        replace_test_global_config(previous);
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(reloaded.user_id.as_deref(), Some(minted.as_str()));
    }

    /// CC writes the config through `writeFileSyncAndFlush_DEPRECATED`
    /// (`config.ts:1312-1319`): a temp file renamed over the target, so a
    /// read sees the old file or the new one. A direct write truncates first,
    /// and a read on another thread that lands in between parses an empty or
    /// half-written file, backs it up as corrupted and caches the default
    /// config under the stats it took before reading.
    #[test]
    fn a_config_read_racing_a_save_never_sees_a_partial_file() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("config-save-race");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let previous = replace_test_global_config(None);
        clear_global_config_cache_for_testing();
        let file = crate::utils::env::get_global_claude_file();
        fs::write(&file, r#"{"userID":"kept"}"#).unwrap();

        let saving = std::sync::Arc::new(AtomicBool::new(true));
        let reader = std::thread::spawn({
            let saving = std::sync::Arc::clone(&saving);
            move || {
                let mut lost = 0usize;
                while saving.load(Ordering::SeqCst) {
                    if load_global_config().user_id.as_deref() != Some("kept") {
                        lost += 1;
                    }
                }
                lost
            }
        });
        for index in 0..200 {
            // Alternate, so every save changes the file.
            let theme = if index % 2 == 0 { "light" } else { "dark" };
            save_global_config(|config| config.theme = Some(theme.to_string())).unwrap();
        }
        saving.store(false, Ordering::SeqCst);
        let lost = reader.join().unwrap();
        let corrupted = fs::read_dir(get_config_backup_dir())
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupted."))
                    .count()
            })
            .unwrap_or(0);
        replace_test_global_config(previous);
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            (lost, corrupted),
            (0, 0),
            "(reads that returned the default config, partial files backed up as corrupted)"
        );
    }

    /// A read of the file that a save overtook must not cache its snapshot
    /// over the save's write-through: under the stats it took, a later read
    /// would keep returning it. The save's file is given the earlier file's
    /// mtime, as a save within the same millisecond leaves it, and a read of a
    /// missing file is overtaken by the save that creates it.
    #[test]
    fn a_config_read_overtaken_by_a_save_does_not_cache_over_it() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("config-overtaken-read");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let previous = replace_test_global_config(None);
        let file = crate::utils::env::get_global_claude_file();

        // The file is missing when the read starts.
        clear_global_config_cache_for_testing();
        let read_from = global_config_cache_generation();
        let missing = read_config_file_stats(&file);
        assert_eq!(missing, None);
        save_global_config(|config| config.theme = Some("light".to_string())).unwrap();
        let stored = cache_global_config(
            file.clone(),
            create_official_default_global_config(),
            missing,
            read_from,
        );
        let after_missing = load_global_config().theme;

        // The file exists, and the save lands within the read's millisecond.
        clear_global_config_cache_for_testing();
        let read_from = global_config_cache_generation();
        let earlier = read_config_file_stats(&file).unwrap();
        let snapshot = read_global_config_value(&file)
            .and_then(load_global_config_from_value)
            .unwrap();
        let earlier_mtime = fs::metadata(&file).unwrap().modified().unwrap();
        save_global_config(|config| config.theme = Some("light-ansi".to_string())).unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(earlier_mtime)
            .unwrap();
        let stored_stale = cache_global_config(file.clone(), snapshot, Some(earlier), read_from);
        let after_existing = load_global_config().theme;

        replace_test_global_config(previous);
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(after_missing.as_deref(), Some("light"));
        assert_eq!(after_existing.as_deref(), Some("light-ansi"));
        assert!(!stored && !stored_stale);
    }

    /// CC writes a symlinked config through to its target, keeping the link
    /// (`file.ts:369-383`); the target ends up without group or other access,
    /// and one the owner made read-only stays read-only.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_saved_through_to_its_target() {
        use std::os::unix::fs::PermissionsExt as _;
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("config-symlink-save");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let previous = replace_test_global_config(None);
        let file = crate::utils::env::get_global_claude_file();
        let target = root.join("real-config.json");
        std::os::unix::fs::symlink("real-config.json", &file).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let mut seen = Vec::new();
        for (initial, theme) in [(0o644, "light"), (0o444, "light-ansi")] {
            fs::write(&target, r#"{"userID":"kept"}"#).unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(initial)).unwrap();
            clear_global_config_cache_for_testing();
            save_global_config(|config| config.theme = Some(theme.to_string())).unwrap();
            let saved: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
            seen.push((
                fs::symlink_metadata(&file)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                saved["theme"].clone(),
                saved["userID"].clone(),
                mode(&target),
            ));
        }

        replace_test_global_config(previous);
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            seen,
            vec![
                (
                    true,
                    serde_json::json!("light"),
                    serde_json::json!("kept"),
                    0o600
                ),
                (
                    true,
                    serde_json::json!("light-ansi"),
                    serde_json::json!("kept"),
                    0o400
                ),
            ]
        );
    }

    #[test]
    fn first_start_time_deserializes_official_iso_string() {
        let json = r#"{"firstStartTime": "2025-07-29T04:29:26.827Z", "projects": {}}"#;
        let config: GlobalConfig =
            serde_json::from_str(json).expect("ISO string firstStartTime must not fail");
        assert_eq!(
            config.first_start_time,
            Some("2025-07-29T04:29:26.827Z".to_string())
        );
    }

    #[test]
    fn mcp_raw_snapshot_survives_disk_cache_save_and_live_replacement() {
        use crate::services::mcp::config::get_mcp_configs_by_scope;
        use crate::services::mcp::types::ConfigScope;
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("mcp-raw-snapshot");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        clear_global_config_cache_for_testing();
        let raw = serde_json::json!({
            "sdk":{"type":"sdk","name":"sdk-host","future":{"nested":null}},
            "bad":{"type":"http","url":"u","oauth":null},
            "nullArgs":{"command":"g","args":null,"env":null,"type":null}
        });
        let file = crate::utils::env::get_global_claude_file();
        let project_key = get_project_path_for_config();
        let initial = serde_json::json!({"mcpServers":raw,"projects":{project_key.clone():{"mcpServers":raw}}});
        fs::write(&file, initial.to_string()).unwrap();
        let loaded = load_global_config();
        assert_eq!(loaded.mcp_servers, Some(raw.clone()));
        assert_eq!(loaded.projects[&project_key].mcp_servers, Some(raw.clone()));
        let cached = load_global_config();
        assert_eq!(cached.mcp_servers, loaded.mcp_servers);
        for scope in [ConfigScope::User, ConfigScope::Local] {
            let result = get_mcp_configs_by_scope(scope);
            assert!(result.servers.is_empty());
            assert_eq!(result.errors.len(), 2);
        }

        // The actual source saveGlobalConfig oracle preserves these raw slots
        // when an unrelated setting changes; no parallel raw mirror exists.
        save_global_config(|config| config.theme = Some("light".to_string())).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["mcpServers"], raw);
        assert_eq!(saved["projects"][&project_key]["mcpServers"], raw);
        clear_global_config_cache_for_testing();
        let reread = load_global_config();
        assert_eq!(reread.mcp_servers, Some(raw.clone()));
        assert_eq!(reread.projects[&project_key].mcp_servers, Some(raw));

        let global_replacement = serde_json::json!({"changed":{"type":"sdk","name":"new-host"}});
        let project_replacement = serde_json::json!({"changed":{"command":"new-command"}});
        save_global_config(|config| {
            config.mcp_servers = Some(global_replacement.clone());
        })
        .unwrap();
        save_current_project_config(|project| {
            project.mcp_servers = Some(project_replacement.clone())
        })
        .unwrap();
        let cached = load_global_config();
        assert_eq!(cached.mcp_servers, Some(global_replacement.clone()));
        assert_eq!(
            cached.projects[&project_key].mcp_servers,
            Some(project_replacement.clone())
        );
        let user = get_mcp_configs_by_scope(ConfigScope::User);
        assert!(user.errors.is_empty());
        assert_eq!(user.servers["changed"].name.as_deref(), Some("new-host"));
        let local = get_mcp_configs_by_scope(ConfigScope::Local);
        assert!(local.errors.is_empty());
        assert_eq!(
            local.servers["changed"].command.as_deref(),
            Some("new-command")
        );
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["mcpServers"], global_replacement);
        assert_eq!(
            saved["projects"][&project_key]["mcpServers"],
            project_replacement
        );

        save_global_config(|config| {
            config.mcp_servers = Some(serde_json::Value::Null);
        })
        .unwrap();
        save_current_project_config(|project| project.mcp_servers = Some(serde_json::Value::Null))
            .unwrap();
        clear_global_config_cache_for_testing();
        let reread = load_global_config();
        assert_eq!(reread.mcp_servers, Some(serde_json::Value::Null));
        assert_eq!(
            reread.projects[&project_key].mcp_servers,
            Some(serde_json::Value::Null)
        );
        save_global_config(|config| {
            config.mcp_servers = None;
        })
        .unwrap();
        save_current_project_config(|project| project.mcp_servers = None).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(saved.get("mcpServers").is_none());
        assert!(saved["projects"][&project_key].get("mcpServers").is_none());
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(root);
    }

    /// CC `config.ts:1439` reads `~/.claude.json` with `jsonParse`, which
    /// keeps a lone surrogate escape: the file is not corrupt, so it is
    /// neither backed up nor replaced by defaults. A Rust String holds U+FFFD.
    #[test]
    fn global_config_with_a_lone_surrogate_matches_official_json_parse() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("config-lone-surrogate");
        fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        clear_global_config_cache_for_testing();
        let file = crate::utils::env::get_global_claude_file();
        fs::write(
            &file,
            r#"{"theme":"dark","mcpServers":{"x":{"command":"a\ud83d"}}}"#,
        )
        .unwrap();
        let loaded = load_global_config();
        assert_eq!(loaded.theme.as_deref(), Some("dark"));
        let raw = serde_json::json!({"x": {"command": "a\u{fffd}"}});
        assert_eq!(loaded.mcp_servers, Some(raw.clone()));
        save_global_config(|config| config.theme = Some("light".to_string())).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["theme"], "light");
        assert_eq!(saved["mcpServers"], raw);
        let corrupted = fs::read_dir(get_config_backup_dir())
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupted."));
        assert!(!corrupted);
        clear_global_config_cache_for_testing();
        let _ = fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod phase_tp_c_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TestEnvGuard};
    use serde_json::json;

    fn lock() -> TestEnvGuard<'static> {
        TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A config home of the test's own: `CLAUDE_CONFIG_DIR` in a temp
    /// directory, writes enabled there only, no thread-local override and an
    /// empty cache. The host's `~/.claude.json` is never read or written.
    struct Home {
        root: PathBuf,
        file: PathBuf,
        previous: Option<GlobalConfig>,
        _guards: [EnvVarGuard; 2],
    }

    impl Home {
        fn new(name: &str, content: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("cometix-config-tp-{name}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let guards = [
                EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
                EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
            ];
            let previous = replace_test_global_config(None);
            clear_global_config_cache_for_testing();
            let file = crate::utils::env::get_global_claude_file();
            assert!(
                file.starts_with(&root),
                "the config file must be the test's own: {}",
                file.display()
            );
            std::fs::write(&file, content).unwrap();
            Self {
                root,
                file,
                previous,
                _guards: guards,
            }
        }

        fn disk(&self) -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&self.file).unwrap()).unwrap()
        }

        fn corrupted_backups(&self) -> usize {
            std::fs::read_dir(get_config_backup_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupted."))
                .count()
        }

        fn mtime(&self) -> SystemTime {
            std::fs::metadata(&self.file).unwrap().modified().unwrap()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            replace_test_global_config(self.previous.take());
            clear_global_config_cache_for_testing();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn at<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a serde_json::Value> {
        path.iter()
            .try_fold(value, |value, key| value.as_object()?.get(*key))
    }

    fn set_at(value: &mut serde_json::Value, path: &[&str], new: serde_json::Value) {
        let (last, parents) = path.split_last().unwrap();
        let mut object = value.as_object_mut().unwrap();
        for key in parents {
            object = object
                .entry(key.to_string())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap();
        }
        object.insert(last.to_string(), new);
    }

    fn is_lower_hex_64(id: &str) -> bool {
        id.len() == 64
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }

    // ------------------------------------------------------------ KC-1

    /// CC `config.ts:196`, `:1759-1765`: `userID` is the only key read. A
    /// `userId` is an unknown key — not the id, kept as it is — and the id is
    /// minted beside it.
    #[test]
    fn a_user_id_spelled_userid_is_an_unknown_key_kept_beside_the_minted_one_like_official() {
        let _env = lock();
        let home = Home::new("user-id-spelling", r#"{"userId":"legacy","numStartups":2}"#);

        assert_eq!(load_global_config().user_id, None);
        assert_eq!(home.corrupted_backups(), 0);

        let minted = get_or_create_user_id();
        assert!(is_lower_hex_64(&minted), "{minted}");
        let disk = home.disk();
        assert_eq!(disk["userId"], "legacy", "{disk}");
        assert_eq!(disk["userID"], minted.as_str(), "{disk}");
        assert_eq!(disk["numStartups"], 2, "{disk}");
        clear_global_config_cache_for_testing();
        assert_eq!(
            load_global_config().user_id.as_deref(),
            Some(minted.as_str())
        );
    }

    /// With both spellings on disk the typed parse succeeds as it is — no
    /// duplicate field, nothing backed up as corrupted — `userID` is the one
    /// read, and a save keeps both keys.
    #[test]
    fn both_user_id_spellings_parse_and_survive_a_save_like_official() {
        let _env = lock();
        let content = r#"{"userId":"legacy","userID":"current"}"#;
        assert!(
            serde_json::from_str::<GlobalConfig>(content).is_ok(),
            "the typed parse takes both keys"
        );
        let home = Home::new("user-id-both", content);

        assert_eq!(load_global_config().user_id.as_deref(), Some("current"));
        assert_eq!(home.corrupted_backups(), 0);

        save_global_config(|config| config.num_startups = 5).unwrap();
        let disk = home.disk();
        assert_eq!(disk["userId"], "legacy", "{disk}");
        assert_eq!(disk["userID"], "current", "{disk}");
        assert_eq!(disk["numStartups"], 5, "{disk}");
    }

    /// CC `config.ts:1759` `if (config.userID)`: an empty id is falsy, so a
    /// new one is minted and written over it.
    #[test]
    fn an_empty_user_id_is_minted_anew_and_written_back_like_official() {
        let _env = lock();
        let home = Home::new("user-id-empty", r#"{"userID":""}"#);

        let minted = get_or_create_user_id();
        assert!(is_lower_hex_64(&minted), "{minted}");
        assert_eq!(home.disk()["userID"], minted.as_str());
        assert_eq!(
            get_or_create_user_id(),
            minted,
            "the minted id is read next"
        );
    }

    // ------------------------------------------------------------ GC-1

    fn wrongly_typed_base() -> serde_json::Value {
        json!({
            "theme": "light",
            "numStartups": 3,
            "hasCompletedOnboarding": true,
            "userID": "u-1",
            "oauthAccount": {
                "accountUuid": "acct-1",
                "emailAddress": "a@example.com",
                "organizationUuid": "org-1"
            },
            "projects": {"/p": {"hasTrustDialogAccepted": true, "lastCost": 1.5}},
            "mcpServers": {"srv": {"command": "run-srv"}}
        })
    }

    /// CC `config.ts:1439-1443` reads `{...createDefault(), ...parsedConfig}`
    /// with no type check, and a save writes back what it read
    /// (`:1227-1239`): a value of a type the port cannot hold reads as its
    /// default alone — not backed up as corrupted, every other key read —
    /// and an unrelated save keeps it, and everything around it, in the file.
    #[test]
    fn a_wrongly_typed_value_falls_back_alone_and_survives_an_unrelated_save_like_official() {
        let _env = lock();
        for (name, path, bad) in [
            ("num-startups", vec!["numStartups"], json!(3.5)),
            ("onboarding", vec!["hasCompletedOnboarding"], json!("true")),
            ("last-cost", vec!["projects", "/p", "lastCost"], json!("x")),
            (
                "billing-type",
                vec!["oauthAccount", "billingType"],
                json!({"tier": "team"}),
            ),
        ] {
            let mut content = wrongly_typed_base();
            set_at(&mut content, &path, bad.clone());
            let home = Home::new(name, &content.to_string());

            let config = load_global_config();
            assert_eq!(home.corrupted_backups(), 0, "{name}");
            assert_eq!(config.theme.as_deref(), Some("light"), "{name}");
            assert_eq!(config.user_id.as_deref(), Some("u-1"), "{name}");
            assert_eq!(
                config
                    .oauth_account
                    .as_ref()
                    .and_then(|account| account.account_uuid.as_deref()),
                Some("acct-1"),
                "{name}"
            );
            assert_eq!(
                config
                    .projects
                    .get("/p")
                    .and_then(|project| project.has_trust_dialog_accepted),
                Some(true),
                "{name}"
            );
            assert!(config.mcp_servers.is_some(), "{name}");

            // An unrelated save (CC writes the whole object it read back).
            save_global_config(|config| config.verbose = Some(true)).unwrap();

            let disk = home.disk();
            assert_eq!(at(&disk, &path), Some(&bad), "{name}: {disk}");
            assert_eq!(disk["verbose"], true, "{name}: {disk}");
            assert_eq!(disk["userID"], "u-1", "{name}: {disk}");
            assert_eq!(
                disk["oauthAccount"]["accountUuid"], "acct-1",
                "{name}: {disk}"
            );
            assert_eq!(
                disk["projects"]["/p"]["hasTrustDialogAccepted"], true,
                "{name}: {disk}"
            );
            assert_eq!(
                disk["mcpServers"]["srv"]["command"], "run-srv",
                "{name}: {disk}"
            );
        }
    }

    /// An update that changes the wrongly typed path writes its new value.
    #[test]
    fn an_update_to_a_wrongly_typed_path_writes_the_new_value_like_official() {
        let _env = lock();
        let home = Home::new("retyped", r#"{"numStartups":3.5,"theme":"light"}"#);
        assert_eq!(load_global_config().num_startups, 0);

        save_global_config(|config| config.num_startups = 7).unwrap();

        let disk = home.disk();
        assert_eq!(disk["numStartups"], 7, "{disk}");
        assert_eq!(disk["theme"], "light", "{disk}");
    }

    /// CC `config.ts:1652-1658` spreads the projects with the update's: a
    /// project the update drops is gone from what is written, its wrongly
    /// typed field with it, while another project's stays.
    #[test]
    fn a_dropped_projects_wrongly_typed_field_does_not_come_back_like_official() {
        let _env = lock();
        let disk = json!({"projects": {
            "/gone": {"lastCost": "x", "hasTrustDialogAccepted": true},
            "/kept": {"lastCost": "y"}
        }});
        let mut config = merge_disk_config_with_official_defaults(disk.clone()).unwrap();

        let output = updated_config_value(
            &disk,
            &mut config,
            SaveKind::CurrentProject,
            &mut |config: &mut GlobalConfig| {
                config.projects.remove("/gone");
            },
        )
        .unwrap()
        .expect("dropping a project is a change");

        assert_eq!(output["projects"].get("/gone"), None, "{output}");
        assert_eq!(output["projects"]["/kept"]["lastCost"], "y", "{output}");
    }

    /// CC replaces `oauthAccount` whole when it stores another account
    /// (`services/oauth/client.ts:564`): the old account's wrongly typed
    /// field does not show up on the new one.
    #[test]
    fn another_accounts_wrongly_typed_field_does_not_carry_over_like_official() {
        let _env = lock();
        let home = Home::new(
            "account-switch",
            r#"{"oauthAccount":{"accountUuid":"acct-1","emailAddress":"a@example.com","organizationUuid":"org-1","billingType":{"tier":"team"}}}"#,
        );
        let _ = load_global_config();

        save_global_config(|config| {
            config.oauth_account = Some(AccountInfo {
                account_uuid: Some("acct-2".to_string()),
                email_address: Some("b@example.com".to_string()),
                organization_uuid: Some("org-2".to_string()),
                ..Default::default()
            });
        })
        .unwrap();

        assert_eq!(
            home.disk()["oauthAccount"],
            json!({
                "accountUuid": "acct-2",
                "emailAddress": "b@example.com",
                "organizationUuid": "org-2"
            })
        );
    }

    /// `cachedExtraUsageDisabledReason` of a type CC never writes reads as
    /// uncached; setting it to "enabled" writes CC's `null`
    /// (`services/claudeAiLimits.ts:443-444`).
    #[test]
    fn a_wrongly_typed_extra_usage_reason_set_to_enabled_writes_null_like_official() {
        let _env = lock();
        let home = Home::new(
            "extra-usage-reason",
            r#"{"cachedExtraUsageDisabledReason":{"reason":"x"},"theme":"light"}"#,
        );
        assert_eq!(
            load_global_config().cached_extra_usage_disabled_reason,
            CachedExtraUsageDisabledReason::Uncached
        );

        save_global_config(|config| {
            config.cached_extra_usage_disabled_reason = CachedExtraUsageDisabledReason::Enabled;
        })
        .unwrap();

        let disk = home.disk();
        assert_eq!(
            disk.get("cachedExtraUsageDisabledReason"),
            Some(&serde_json::Value::Null),
            "{disk}"
        );
        assert_eq!(disk["theme"], "light", "{disk}");
    }

    /// The search for wrongly typed paths is remembered per disk object: a
    /// second read of the same content takes what the first found. Shown by
    /// tampering with the remembered paths — the second read follows them —
    /// while a different object is searched anew.
    #[test]
    fn a_second_read_of_the_same_content_reuses_the_untyped_paths_found() {
        let _env = lock();
        let disk = json!({"numStartups": 3.5, "theme": "light"});
        let first = merge_disk_config_with_official_defaults(disk.clone()).unwrap();
        assert_eq!(first.theme.as_deref(), Some("light"));
        {
            let mut memo = UNTYPED_PATHS_MEMO.lock().unwrap();
            let (_, untyped) = memo.as_mut().expect("the search is remembered");
            assert_eq!(*untyped, vec![vec!["numStartups".to_string()]]);
            untyped.push(vec!["theme".to_string()]);
        }

        let second = merge_disk_config_with_official_defaults(disk).unwrap();
        assert_eq!(
            second.theme.as_deref(),
            Some("dark"),
            "the remembered paths are used, not searched again"
        );

        let other = merge_disk_config_with_official_defaults(
            json!({"numStartups": 3.5, "theme": "light", "verbose": true}),
        )
        .unwrap();
        assert_eq!(
            other.theme.as_deref(),
            Some("light"),
            "another object is searched"
        );
    }

    /// CC spreads a parsed value that is no object into the defaults
    /// (`config.ts:1439-1443`): it reads as the defaults, and a save writes
    /// an object again. (The port also backs the file up as corrupted, a
    /// registered deviation not asserted here.)
    #[test]
    fn a_config_that_is_no_object_reads_as_the_defaults_like_official() {
        let _env = lock();
        let home = Home::new("number-root", "5");

        let config = load_global_config();
        assert_eq!(config.num_startups, 0);
        assert_eq!(config.theme.as_deref(), Some("dark"));
        assert_eq!(config.user_id, None);

        save_global_config(|config| config.num_startups = 1).unwrap();
        let disk = home.disk();
        assert!(disk.is_object(), "{disk}");
        assert_eq!(disk["numStartups"], 1, "{disk}");
    }

    // ------------------------------------------------------------ GC-2

    /// CC `config.ts:1230-1233`: an updater that returns `current` writes
    /// nothing — the file keeps its bytes and its mtime.
    #[test]
    fn an_update_that_changes_nothing_writes_nothing_like_official() {
        let _env = lock();
        let home = Home::new("empty-update", r#"{"numStartups":3,"theme":"light"}"#);
        let _ = load_global_config();
        let bytes = std::fs::read(&home.file).unwrap();
        let mtime = home.mtime();
        let writes = get_global_config_write_count();

        save_global_config(|_| {}).unwrap();

        assert_eq!(get_global_config_write_count(), writes);
        assert_eq!(std::fs::read(&home.file).unwrap(), bytes);
        assert_eq!(home.mtime(), mtime);
    }

    /// CC `config.ts:1227-1239` writes back the object it read with the
    /// update spread over it: one `numStartups` save leaves an unknown
    /// `oauthAccount` subfield, a `tipsHistory` entry that is no integer, a
    /// project's `allowedTools` in string form, an integer written as one,
    /// the key order, and a missing `installMethod` (the in-memory migration
    /// is never persisted) as they were.
    #[test]
    fn a_save_writes_back_what_it_did_not_change_as_it_was_like_official() {
        let _env = lock();
        let home = Home::new(
            "untouched",
            r#"{"theme":"light","oauthAccount":{"accountUuid":"acct-1","emailAddress":"a@example.com","organizationUuid":"org-1","futureField":{"x":1}},"tipsHistory":{"t1":3,"t2":"later"},"autoUpdaterStatus":"installed","numStartups":3,"projects":{"/p":{"allowedTools":"Bash","lastCost":2}},"zFutureKey":true}"#,
        );
        let _ = load_global_config();

        save_global_config(|config| config.num_startups += 1).unwrap();

        let disk = home.disk();
        assert_eq!(
            disk.as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "theme",
                "oauthAccount",
                "tipsHistory",
                "autoUpdaterStatus",
                "numStartups",
                "projects",
                "zFutureKey"
            ],
            "{disk}"
        );
        assert_eq!(disk["numStartups"], 4, "{disk}");
        assert_eq!(
            disk["oauthAccount"]["futureField"],
            json!({"x": 1}),
            "{disk}"
        );
        assert_eq!(
            disk["tipsHistory"],
            json!({"t1": 3, "t2": "later"}),
            "{disk}"
        );
        assert_eq!(disk["projects"]["/p"]["allowedTools"], "Bash", "{disk}");
        assert!(disk["projects"]["/p"]["lastCost"].is_u64(), "{disk}");
        assert_eq!(disk.get("installMethod"), None, "{disk}");
        assert_eq!(disk["zFutureKey"], true, "{disk}");
    }

    /// CC `saveCurrentProjectConfig` spreads the projects it read, history
    /// and all (`config.ts:1652-1658`); `saveGlobalConfig` writes
    /// `removeProjectHistory(current.projects)` whatever its update did to
    /// them (`:822-823`).
    #[test]
    fn a_project_save_keeps_history_and_a_global_save_drops_it_and_project_edits_like_official() {
        let _env = lock();
        let key = get_project_path_for_config();
        let mut content = json!({"numStartups": 1, "projects": {
            "/other": {"history": [{"display": "two"}], "lastCost": 1}
        }});
        set_at(
            &mut content,
            &["projects", key.as_str()],
            json!({"history": [{"display": "one"}], "lastCost": 1}),
        );
        let home = Home::new("project-history", &content.to_string());
        let _ = load_global_config();

        save_current_project_config(|project| project.last_cost = Some(5.0)).unwrap();
        let disk = home.disk();
        let current = &disk["projects"][key.as_str()];
        assert_eq!(current["lastCost"], 5.0, "{disk}");
        assert_eq!(current["history"], json!([{"display": "one"}]), "{disk}");
        assert_eq!(
            disk["projects"]["/other"]["history"],
            json!([{"display": "two"}]),
            "{disk}"
        );

        save_global_config(|config| {
            config.num_startups += 1;
            if let Some(project) = config.projects.get_mut("/other") {
                project.last_cost = Some(9.0);
            }
        })
        .unwrap();
        let disk = home.disk();
        assert_eq!(disk["numStartups"], 2, "{disk}");
        assert_eq!(
            disk["projects"][key.as_str()].get("history"),
            None,
            "{disk}"
        );
        assert_eq!(disk["projects"]["/other"].get("history"), None, "{disk}");
        assert_eq!(
            disk["projects"]["/other"]["lastCost"], 1,
            "the global save does not take the update's project edit: {disk}"
        );
    }

    /// Emptying `customApiKeyResponses.approved` (CC spreads the record,
    /// `{...current.customApiKeyResponses, approved: []}`) keeps a subfield
    /// the port does not model.
    #[test]
    fn emptying_approved_keys_keeps_the_records_unknown_subfield_like_official() {
        let _env = lock();
        let home = Home::new(
            "api-key-responses",
            r#"{"customApiKeyResponses":{"approved":["k1"],"rejected":["k2"],"futureSub":1},"theme":"light"}"#,
        );
        let _ = load_global_config();

        save_global_config(|config| {
            config
                .custom_api_key_responses
                .get_or_insert_with(Default::default)
                .approved = Some(Vec::new());
        })
        .unwrap();

        assert_eq!(
            home.disk()["customApiKeyResponses"],
            json!({"approved": [], "rejected": ["k2"], "futureSub": 1})
        );
    }

    /// CC spreads `oauthAccount` to update the account it holds
    /// (`services/oauth/client.ts:232-236`) and replaces it whole for another
    /// (`:564`): the same account renamed keeps an unknown subfield; the same
    /// account in another organization does not.
    #[test]
    fn an_unknown_account_subfield_survives_a_rename_but_not_an_organization_change_like_official()
    {
        let _env = lock();
        let home = Home::new(
            "account-org",
            r#"{"hasCompletedOnboarding":true,"oauthAccount":{"accountUuid":"acct-1","emailAddress":"a@example.com","organizationUuid":"org-1","futureField":1}}"#,
        );
        let _ = load_global_config();

        save_global_config(|config| {
            config.oauth_account.as_mut().unwrap().display_name = Some("Dee".to_string());
        })
        .unwrap();
        let disk = home.disk();
        assert_eq!(disk["oauthAccount"]["futureField"], 1, "{disk}");
        assert_eq!(disk["oauthAccount"]["displayName"], "Dee", "{disk}");

        save_global_config(|config| {
            config.oauth_account.as_mut().unwrap().organization_uuid = Some("org-2".to_string());
        })
        .unwrap();
        let disk = home.disk();
        assert_eq!(disk["oauthAccount"].get("futureField"), None, "{disk}");
        assert_eq!(disk["oauthAccount"]["organizationUuid"], "org-2", "{disk}");
        assert_eq!(disk["oauthAccount"]["displayName"], "Dee", "{disk}");
    }

    /// CC `config.ts:1645-1651`: the default project config returned as it
    /// is for a project not saved yet writes nothing.
    #[test]
    fn a_no_op_save_for_an_unsaved_current_project_adds_no_project_like_official() {
        let _env = lock();
        let key = get_project_path_for_config();
        let home = Home::new(
            "unsaved-project",
            r#"{"numStartups":2,"projects":{"/other":{"lastCost":1}}}"#,
        );
        let _ = load_global_config();
        let writes = get_global_config_write_count();

        save_current_project_config(|_| {}).unwrap();

        let disk = home.disk();
        assert_eq!(disk["projects"].get(key.as_str()), None, "{disk}");
        assert_eq!(get_global_config_write_count(), writes);
    }

    /// CC writes the same content again and takes the update into its cache
    /// (`config.ts:827-833`): an update whose written content is the file's
    /// own — `verbose` unset, which the default filter leaves out as it was —
    /// writes nothing and still reaches the cache.
    #[test]
    fn an_update_written_as_the_same_content_still_reaches_the_cache_like_official() {
        let _env = lock();
        let home = Home::new("same-content", r#"{"numStartups":3}"#);
        assert_eq!(load_global_config().verbose, Some(false));
        let bytes = std::fs::read(&home.file).unwrap();
        let writes = get_global_config_write_count();

        save_global_config(|config| config.verbose = None).unwrap();

        assert_eq!(get_global_config_write_count(), writes);
        assert_eq!(std::fs::read(&home.file).unwrap(), bytes);
        assert_eq!(load_global_config().verbose, None);
    }

    /// CC `config.ts:1444-1448`, `:1466-1468`: a config that does not parse is
    /// the dialog's error, carrying the defaults a reset writes, and the file
    /// stays as it was. A read without `throwOnInvalid` keeps one copy per
    /// content (`:1521-1551`).
    #[test]
    fn a_config_that_does_not_parse_is_left_alone_and_copied_once() {
        let _env = lock();
        let broken = r#"{"theme":"light","keep":1,"#;
        let home = Home::new("broken-refused", broken);

        let error = enable_configs().unwrap_err();
        let error = error
            .downcast_ref::<crate::utils::errors::ConfigParseError>()
            .expect("a parse error");
        assert_eq!(error.file_path, home.file.display().to_string());
        let defaults = error.default_config.as_object().expect("defaults");
        assert_eq!(defaults["theme"], "dark");
        assert!(defaults.values().all(|value| !value.is_null()));
        assert_eq!(home.corrupted_backups(), 0);

        let _ = load_global_config();
        clear_global_config_cache_for_testing();
        let _ = load_global_config();
        assert_eq!(home.corrupted_backups(), 1);
        assert_eq!(std::fs::read_to_string(&home.file).unwrap(), broken);
    }
}
