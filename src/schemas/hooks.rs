//! Hook Zod schemas extracted to break import cycles.
//!
//! Maps to: CC `schemas/hooks.ts` — hook-related schema definitions that were
//! originally in `utils/settings/types.ts`, extracted so settings/types and
//! plugins/schemas both import from this shared location instead of each
//! other.
//!
//! The serde types below are the post-parse projections of the schemas' `z.infer`
//! exports (the `FileReadInput` pattern); the `*_schema()` functions are CC's
//! `lazySchema` factories in their settled Rust shape (`static OnceLock`).

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use crate::services::hooks::HOOK_EVENTS;
use crate::utils::shell::shell_provider::SHELL_TYPES;
use crate::utils::zod::{self, Schema};

// ════════════════════════════════════════════════════════════
// Inferred types — map to CC `z.infer` exports at schemas/hooks.ts:216-222
// ════════════════════════════════════════════════════════════

/// Maps to: CC `HookCommand` (`schemas/hooks.ts:216`), the union of the hooks
/// a settings file can declare.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum HookCommand {
    Command(BashCommandHook),
    Prompt(PromptHook),
    Agent(AgentHook),
    Http(HttpHook),
}

// `timeout` is read from JSON, which has no NaN, so equality is reflexive.
impl Eq for HookCommand {}

impl HookCommand {
    /// The member every arm has, CC `hook.if`.
    pub fn condition(&self) -> Option<&str> {
        match self {
            Self::Command(hook) => hook.condition.as_deref(),
            Self::Prompt(hook) => hook.condition.as_deref(),
            Self::Agent(hook) => hook.condition.as_deref(),
            Self::Http(hook) => hook.condition.as_deref(),
        }
    }

    /// CC `hook.timeout`, in seconds.
    pub fn timeout(&self) -> Option<f64> {
        match self {
            Self::Command(hook) => hook.timeout,
            Self::Prompt(hook) => hook.timeout,
            Self::Agent(hook) => hook.timeout,
            Self::Http(hook) => hook.timeout,
        }
    }

    /// CC `hook.statusMessage`.
    pub fn status_message(&self) -> Option<&str> {
        match self {
            Self::Command(hook) => hook.status_message.as_deref(),
            Self::Prompt(hook) => hook.status_message.as_deref(),
            Self::Agent(hook) => hook.status_message.as_deref(),
            Self::Http(hook) => hook.status_message.as_deref(),
        }
    }

    /// CC `hook.once`.
    pub fn once(&self) -> Option<bool> {
        match self {
            Self::Command(hook) => hook.once,
            Self::Prompt(hook) => hook.once,
            Self::Agent(hook) => hook.once,
            Self::Http(hook) => hook.once,
        }
    }

    /// CC `hook.type`.
    pub fn hook_type(&self) -> &'static str {
        match self {
            Self::Command(_) => "command",
            Self::Prompt(_) => "prompt",
            Self::Agent(_) => "agent",
            Self::Http(_) => "http",
        }
    }

    /// The arm's own text: `command`, `prompt`, `prompt` or `url`.
    pub fn content(&self) -> &str {
        match self {
            Self::Command(hook) => &hook.command,
            Self::Prompt(hook) => &hook.prompt,
            Self::Agent(hook) => &hook.prompt,
            Self::Http(hook) => &hook.url,
        }
    }
}

/// Maps to: CC `BashCommandHook` (`schemas/hooks.ts:217`), a user-configured
/// shell command hook.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BashCommandHook {
    /// Shell command string to execute.
    pub command: String,
    /// Optional shell type override (default: system shell).
    pub shell: Option<String>,
    /// Optional timeout in seconds: `z.number().positive()`, so `0.5` and
    /// JSON's `30.0` are valid and must not fail the whole configuration.
    pub timeout: Option<f64>,
    /// Conditional execution pattern (tool input matcher).
    /// Maps to: CC schemas/hooks.ts `if` field.
    #[serde(rename = "if")]
    pub condition: Option<String>,
    /// Display message shown during hook execution.
    /// Maps to: CC schemas/hooks.ts `statusMessage` field. CC's object schema
    /// strips a `status` key, so it is not read as this one.
    #[serde(rename = "statusMessage")]
    pub status_message: Option<String>,
    /// Run-once flag — hook is removed after first execution.
    /// Maps to: CC schemas/hooks.ts `once` field.
    pub once: Option<bool>,
    /// Background execution flag — hook runs asynchronously.
    /// Maps to: CC schemas/hooks.ts `async` field.
    #[serde(rename = "async")]
    pub is_async: Option<bool>,
    /// Rewake model on exit code 2 for background hooks.
    /// Maps to: CC schemas/hooks.ts `asyncRewake` field.
    #[serde(rename = "asyncRewake")]
    pub async_rewake: Option<bool>,
}

// `timeout` is read from JSON, which has no NaN, so equality is reflexive.
impl Eq for BashCommandHook {}

impl BashCommandHook {
    /// [`hook_timeout_ms`] of this hook's `timeout`.
    pub fn timeout_ms(&self, default_ms: u64) -> u64 {
        hook_timeout_ms(self.timeout, default_ms)
    }
}

/// Maps to: CC `hook.timeout ? hook.timeout * 1000 : timeoutMs`
/// (`utils/hooks.ts:2195`, `execHttpHook.ts:147-149`), whole milliseconds as
/// `setTimeout` takes them. Past `setTimeout`'s 2^31-1 ms Node fires after
/// 1 ms, timing the hook out at once; per ENV_REDESIGN D9 such a value takes
/// `default_ms` instead.
pub fn hook_timeout_ms(timeout: Option<f64>, default_ms: u64) -> u64 {
    match timeout {
        Some(seconds) if seconds > 0.0 => {
            let ms = (seconds * 1000.0).trunc();
            if ms >= 1.0 && ms <= f64::from(i32::MAX) {
                ms as u64
            } else {
                default_ms
            }
        }
        _ => default_ms,
    }
}

/// Maps to: CC `PromptHook` (`schemas/hooks.ts:218`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptHook {
    pub prompt: String,
    #[serde(rename = "if")]
    pub condition: Option<String>,
    /// In seconds.
    pub timeout: Option<f64>,
    pub model: Option<String>,
    pub status_message: Option<String>,
    pub once: Option<bool>,
}

/// Maps to: CC `AgentHook` (`schemas/hooks.ts:219`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHook {
    pub prompt: String,
    #[serde(rename = "if")]
    pub condition: Option<String>,
    /// In seconds.
    pub timeout: Option<f64>,
    pub model: Option<String>,
    pub status_message: Option<String>,
    pub once: Option<bool>,
}

/// Maps to: CC `HttpHook` (`schemas/hooks.ts:220`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpHook {
    pub url: String,
    #[serde(rename = "if")]
    pub condition: Option<String>,
    /// In seconds.
    pub timeout: Option<f64>,
    pub headers: Option<std::collections::HashMap<String, String>>,
    pub allowed_env_vars: Option<Vec<String>>,
    pub status_message: Option<String>,
    pub once: Option<bool>,
}

/// A single hook configuration entry from settings.
///
/// Maps to: CC `HookMatcher` (`schemas/hooks.ts:221`), widened with the
/// `PluginHookMatcher` bookkeeping fields (`utils/settings/types.ts`) the
/// loading chain attaches — CC keeps those on a separate extending type; the
/// merged shape here is the settled Rust carrier for both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookConfigEntry {
    /// Pattern to match against (tool name, event name, etc.).
    /// Empty or "*" matches everything.
    pub matcher: Option<String>,
    /// Hook commands to execute when matched.
    pub hooks: Vec<HookCommand>,
    /// Maps to: CC `PluginHookMatcher.pluginRoot`.
    #[serde(skip)]
    pub plugin_root: Option<String>,
    /// Maps to: CC `PluginHookMatcher.pluginName`.
    #[serde(skip)]
    pub plugin_name: Option<String>,
    /// Maps to: CC `PluginHookMatcher.pluginId`.
    #[serde(skip)]
    pub plugin_id: Option<String>,
}

/// Hooks configuration grouped by event type.
///
/// Maps to: CC `HooksSettings` (`schemas/hooks.ts:222`) —
/// `Partial<Record<HookEvent, HookMatcher[]>>`.
pub type HooksConfig = std::collections::HashMap<String, Vec<HookConfigEntry>>;

/// Rust-only projection of what is run: the prompt, agent and http executors
/// are not wired yet (registered seam, `docs/COMPONENTS_HOOKS_FAMILY_AUDIT.md`),
/// while CC runs all four. From a value `HooksSchema` already accepted (`value`
/// is its parse result) the other arms are left out here, with a debug log.
/// Every matcher stays, also when no command hook is left in it: CC counts
/// matchers (`hasWorktreeCreateHook`,
/// `utils/hooks.ts:4910-4920`), so `"WorktreeCreate": [{"hooks": []}]` is
/// still a configured hook. Only `type: "command"` runs; after `HooksSchema`
/// every hook carries its `type`.
pub fn command_hook_projection(value: &serde_json::Value) -> serde_json::Value {
    let mut projected = value.clone();
    let Some(events) = projected.as_object_mut() else {
        return projected;
    };
    for (event, matchers) in events.iter_mut() {
        let Some(matchers) = matchers.as_array_mut() else {
            continue;
        };
        for matcher in matchers.iter_mut() {
            if let Some(hooks) = matcher
                .get_mut("hooks")
                .and_then(serde_json::Value::as_array_mut)
            {
                hooks.retain(|hook| {
                    let kind = hook.get("type").and_then(serde_json::Value::as_str);
                    let runs = kind == Some("command");
                    if !runs {
                        crate::utils::debug::log_for_debugging(&format!(
                            "Skipping {} hook for {event}: this build does not run it",
                            kind.unwrap_or("untyped")
                        ));
                    }
                    runs
                });
            }
        }
    }
    projected
}

/// Maps to: CC `HookCallback` (`types/hooks.ts:211-226`) — an SDK-registered
/// hook resolved by calling back into the consumer instead of spawning a
/// command. The Rust callback receives (input, tool_use_id) and returns the
/// raw HookJSONOutput value; the print leg validates it against
/// `hook_json_output_schema` before it reaches the execution chain (CC's
/// `sendRequest(­hookJSONOutputSchema())` does the same). The abort signal,
/// hookIndex, and app-state context legs of CC's signature have no Rust
/// counterpart on this seam yet.
#[derive(Clone)]
pub struct HookCallback {
    pub callback: std::sync::Arc<
        dyn Fn(
                serde_json::Value,
                Option<String>,
            ) -> futures::future::BoxFuture<'static, serde_json::Value>
            + Send
            + Sync,
    >,
    /// Timeout in seconds for this hook.
    pub timeout: Option<u64>,
    /// Maps to: CC `internal?: boolean` (`types/hooks.ts:224-225`): a callback
    /// the CLI registers for its own bookkeeping (session file access). A
    /// batch of only these runs without progress, results or a run record
    /// (`utils/hooks.ts:2034-2064`).
    pub internal: bool,
}

impl std::fmt::Debug for HookCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookCallback")
            .field("timeout", &self.timeout)
            .field("internal", &self.internal)
            .finish_non_exhaustive()
    }
}

impl PartialEq for HookCallback {
    fn eq(&self, other: &Self) -> bool {
        self.timeout == other.timeout && self.internal == other.internal
    }
}

/// Maps to: CC `utils/hooks.ts:356` — the union the execution chain consumes
/// (`HookCommand | HookCallback | FunctionHook`). Function hooks only come from
/// session storage (`hooks.ts:1553-1562`).
#[derive(Clone, Debug, PartialEq)]
pub enum RegisteredHook {
    Command(HookCommand),
    Callback(HookCallback),
    Function(crate::utils::hooks::session_hooks::FunctionHook),
}

impl RegisteredHook {
    /// The hook's own timeout (seconds), whichever arm carries it.
    pub fn timeout(&self) -> Option<f64> {
        match self {
            RegisteredHook::Command(command) => command.timeout(),
            RegisteredHook::Callback(callback) => callback.timeout.map(|seconds| seconds as f64),
            // A function hook's timeout is in milliseconds (`hooks.ts:4757`).
            RegisteredHook::Function(function) => {
                function.timeout.map(|millis| millis as f64 / 1000.0)
            }
        }
    }
}

/// Maps to: CC `HookCallbackMatcher` (`types/hooks.ts:228-232`) merged with
/// the `PluginHookMatcher` bookkeeping the loading chain attaches — the
/// matcher shape the REGISTERED (SDK/plugin) channel and the execution chain
/// share once settings entries are folded in.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RegisteredHookMatcher {
    pub matcher: Option<String>,
    pub hooks: Vec<RegisteredHook>,
    pub plugin_root: Option<String>,
    pub plugin_name: Option<String>,
    pub plugin_id: Option<String>,
}

impl RegisteredHookMatcher {
    /// Fold a settings-sourced entry into the execution-chain shape (the
    /// merge point CC's `getHooksConfig` reaches by typing).
    pub fn from_config_entry(entry: &HookConfigEntry) -> Self {
        RegisteredHookMatcher {
            matcher: entry.matcher.clone(),
            hooks: entry
                .hooks
                .iter()
                .cloned()
                .map(RegisteredHook::Command)
                .collect(),
            plugin_root: entry.plugin_root.clone(),
            plugin_name: entry.plugin_name.clone(),
            plugin_id: entry.plugin_id.clone(),
        }
    }
}

/// The merged, execution-facing hooks table (settings + registered sources).
pub type RegisteredHooks = std::collections::HashMap<String, Vec<RegisteredHookMatcher>>;

// ════════════════════════════════════════════════════════════
// Zod carrier schemas
// ════════════════════════════════════════════════════════════

/// Maps to: CC `IfConditionSchema` (`schemas/hooks.ts:19-27`) — shared `if`
/// condition field using permission rule syntax to filter hooks before
/// spawning. (CC memoizes via lazySchema; the factory here is pure, so the
/// build sites clone an identical value.)
fn if_condition_schema() -> Schema {
    zod::string().optional().describe(
        "Permission rule syntax to filter when this hook runs (e.g., \"Bash(git *)\"). Only runs if the tool call matches the pattern. Avoids spawning hooks for non-matching commands.",
    )
}

/// Maps to: CC `buildHookSchemas()` (`schemas/hooks.ts:31-173`) — internal
/// factory for the four hook variants. Returns (command, prompt, http, agent)
/// in CC's declaration order.
fn build_hook_schemas() -> (Schema, Schema, Schema, Schema) {
    let bash_command_hook_schema = zod::object(vec![
        (
            "type",
            zod::literal(serde_json::json!("command")).describe("Shell command hook type"),
        ),
        ("command", zod::string().describe("Shell command to execute")),
        ("if", if_condition_schema()),
        (
            "shell",
            zod::enumeration(SHELL_TYPES.iter().map(|s| s.as_str()).collect())
                .optional()
                .describe(
                    "Shell interpreter. 'bash' uses your $SHELL (bash/zsh/sh); 'powershell' uses pwsh. Defaults to bash.",
                ),
        ),
        (
            "timeout",
            zod::number()
                .positive()
                .optional()
                .describe("Timeout in seconds for this specific command"),
        ),
        (
            "statusMessage",
            zod::string()
                .optional()
                .describe("Custom status message to display in spinner while hook runs"),
        ),
        (
            "once",
            zod::boolean()
                .optional()
                .describe("If true, hook runs once and is removed after execution"),
        ),
        (
            "async",
            zod::boolean()
                .optional()
                .describe("If true, hook runs in background without blocking"),
        ),
        (
            "asyncRewake",
            zod::boolean().optional().describe(
                "If true, hook runs in background and wakes the model on exit code 2 (blocking error). Implies async.",
            ),
        ),
    ]);

    let prompt_hook_schema = zod::object(vec![
        (
            "type",
            zod::literal(serde_json::json!("prompt")).describe("LLM prompt hook type"),
        ),
        (
            "prompt",
            zod::string().describe(
                "Prompt to evaluate with LLM. Use $ARGUMENTS placeholder for hook input JSON.",
            ),
        ),
        ("if", if_condition_schema()),
        (
            "timeout",
            zod::number()
                .positive()
                .optional()
                .describe("Timeout in seconds for this specific prompt evaluation"),
        ),
        (
            "model",
            zod::string().optional().describe(
                "Model to use for this prompt hook (e.g., \"claude-sonnet-4-6\"). If not specified, uses the default small fast model.",
            ),
        ),
        (
            "statusMessage",
            zod::string()
                .optional()
                .describe("Custom status message to display in spinner while hook runs"),
        ),
        (
            "once",
            zod::boolean()
                .optional()
                .describe("If true, hook runs once and is removed after execution"),
        ),
    ]);

    let http_hook_schema = zod::object(vec![
        (
            "type",
            zod::literal(serde_json::json!("http")).describe("HTTP hook type"),
        ),
        (
            "url",
            zod::string()
                .url()
                .describe("URL to POST the hook input JSON to"),
        ),
        ("if", if_condition_schema()),
        (
            "timeout",
            zod::number()
                .positive()
                .optional()
                .describe("Timeout in seconds for this specific request"),
        ),
        (
            "headers",
            zod::record(zod::string()).optional().describe(
                "Additional headers to include in the request. Values may reference environment variables using $VAR_NAME or ${VAR_NAME} syntax (e.g., \"Authorization\": \"Bearer $MY_TOKEN\"). Only variables listed in allowedEnvVars will be interpolated.",
            ),
        ),
        (
            "allowedEnvVars",
            zod::array(zod::string()).optional().describe(
                "Explicit list of environment variable names that may be interpolated in header values. Only variables listed here will be resolved; all other $VAR references are left as empty strings. Required for env var interpolation to work.",
            ),
        ),
        (
            "statusMessage",
            zod::string()
                .optional()
                .describe("Custom status message to display in spinner while hook runs"),
        ),
        (
            "once",
            zod::boolean()
                .optional()
                .describe("If true, hook runs once and is removed after execution"),
        ),
    ]);

    // No transform on the agent prompt: this schema feeds parseSettingsFile,
    // and updateSettingsForSource round-trips the parsed result through
    // JSON.stringify — a transformed function value would be silently dropped,
    // deleting the user's prompt from settings.json (gh-24920, CC-79).
    let agent_hook_schema = zod::object(vec![
        (
            "type",
            zod::literal(serde_json::json!("agent")).describe("Agentic verifier hook type"),
        ),
        (
            "prompt",
            zod::string().describe(
                "Prompt describing what to verify (e.g. \"Verify that unit tests ran and passed.\"). Use $ARGUMENTS placeholder for hook input JSON.",
            ),
        ),
        ("if", if_condition_schema()),
        (
            "timeout",
            zod::number()
                .positive()
                .optional()
                .describe("Timeout in seconds for agent execution (default 60)"),
        ),
        (
            "model",
            zod::string().optional().describe(
                "Model to use for this agent hook (e.g., \"claude-sonnet-4-6\"). If not specified, uses Haiku.",
            ),
        ),
        (
            "statusMessage",
            zod::string()
                .optional()
                .describe("Custom status message to display in spinner while hook runs"),
        ),
        (
            "once",
            zod::boolean()
                .optional()
                .describe("If true, hook runs once and is removed after execution"),
        ),
    ]);

    (
        bash_command_hook_schema,
        prompt_hook_schema,
        http_hook_schema,
        agent_hook_schema,
    )
}

/// Maps to: CC `HookCommandSchema` (`schemas/hooks.ts:176-190`) — hook command
/// schema (excludes function hooks — they can't be persisted). Union order is
/// CC's: command, prompt, agent, http.
pub fn hook_command_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let (bash_command, prompt, http, agent) = build_hook_schemas();
        zod::discriminated_union("type", vec![bash_command, prompt, agent, http])
    })
}

/// Maps to: CC `HookMatcherSchema` (`schemas/hooks.ts:194-205`) — matcher
/// configuration with multiple hooks.
pub fn hook_matcher_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::object(vec![
            (
                "matcher",
                zod::string()
                    .optional()
                    .describe("String pattern to match (e.g. tool names like \"Write\")"),
            ),
            (
                "hooks",
                zod::array(hook_command_schema().clone())
                    .describe("List of hooks to execute when the matcher matches"),
            ),
        ])
    })
}

/// Maps to: CC `HooksSchema` (`schemas/hooks.ts:211-213`) — hooks
/// configuration keyed by hook event; partialRecord since not all hook events
/// need to be defined.
pub fn hooks_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::partial_record(
            HOOK_EVENTS.iter().map(|e| e.as_str()).collect(),
            zod::array(hook_matcher_schema().clone()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::zod::safe_parse;
    use serde_json::json;

    #[test]
    fn hooks_schema_accepts_partial_events_and_rejects_unknown_keys() {
        let ok = json!({
            "PreToolUse": [{
                "matcher": "Bash",
                "hooks": [{"type": "command", "command": "echo hi", "timeout": 5}],
            }],
            "SessionStart": [{
                "hooks": [{"type": "prompt", "prompt": "check $ARGUMENTS"}],
            }],
        });
        assert!(safe_parse(hooks_schema(), &ok).is_ok());

        // An unknown event key is invalid_key with the key on the path.
        let error = safe_parse(hooks_schema(), &json!({"NotAnEvent": []}))
            .expect_err("unknown event fails");
        assert_eq!(error.issues[0].code.as_str(), "invalid_key");
        assert_eq!(error.issues[0].message, "Invalid key in record");

        // A hook missing its discriminator arm fields fails inside the arm.
        let bad_hook = json!({
            "PreToolUse": [{"hooks": [{"type": "command"}]}],
        });
        assert!(safe_parse(hooks_schema(), &bad_hook).is_err());
    }

    #[test]
    fn hook_command_union_discriminates_all_four_arms() {
        let s = hook_command_schema();
        assert!(safe_parse(s, &json!({"type": "command", "command": "ls"})).is_ok());
        assert!(safe_parse(s, &json!({"type": "prompt", "prompt": "p"})).is_ok());
        assert!(safe_parse(s, &json!({"type": "agent", "prompt": "verify"})).is_ok());
        assert!(safe_parse(s, &json!({"type": "http", "url": "https://x.test/hook"})).is_ok());
        // http requires a URL-shaped url.
        assert!(safe_parse(s, &json!({"type": "http", "url": "not a url"})).is_err());
        // Unknown discriminator fails on the tag path.
        let error =
            safe_parse(s, &json!({"type": "function"})).expect_err("function hooks not persisted");
        assert_eq!(error.issues[0].path.len(), 1);
    }
}

#[cfg(test)]
mod phase_tp_c_tests {
    use super::*;
    use serde_json::json;

    /// CC `schemas/hooks.ts:32-163`: a command hook's spinner text is
    /// `statusMessage`; the object schema strips a `status` key, so it is not
    /// read as the message, and next to `statusMessage` it fails nothing.
    #[test]
    fn a_hook_status_key_is_not_its_status_message_like_official() {
        let alone: BashCommandHook =
            serde_json::from_value(json!({"command": "x", "status": "s"})).unwrap();
        assert_eq!(alone.status_message, None);

        let both: BashCommandHook =
            serde_json::from_value(json!({"command": "x", "status": "s", "statusMessage": "m"}))
                .unwrap();
        assert_eq!(both.status_message.as_deref(), Some("m"));

        let parsed = crate::utils::zod::safe_parse(
            hook_command_schema(),
            &json!({"type": "command", "command": "x", "status": "s", "statusMessage": "m"}),
        )
        .expect("a stray status key fails nothing");
        assert_eq!(parsed.get("status"), None, "{parsed}");
        assert_eq!(parsed["statusMessage"], "m", "{parsed}");
    }
}
