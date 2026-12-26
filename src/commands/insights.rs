//! Maps to: CC `commands/insights.ts`, the `/insights` usage report: each
//! session's statistics (cached in `<config>/usage-data/session-meta`),
//! model-extracted facets for up to 50 sessions (`usage-data/facets`), the
//! narrative sections Opus writes from both, an HTML report at
//! `usage-data/report.html`, and the prompt that tells the model what the
//! user was shown.
//!
//! The cache files are the ones CC writes, in the same JSON, so either
//! program reuses the other's work. Two reads differ from CC's:
//! - `@cometix offset:` a cached session meta without the shape CC writes is
//!   read as absent, and the session is analysed again (CC takes whatever
//!   `JSON.parse` returns, and its later arithmetic yields `NaN` or throws);
//! - `@cometix offset:` a cached facets file that fails CC's validation is
//!   not deleted. CC deletes it so that it is extracted again; the cache is
//!   shared with CC, so the file stays until this run extracts that
//!   session's facets again and overwrites it.
//!
//! Transcript fields are read in the JSON types CC writes them in; a field
//! of another type counts as absent where CC would coerce it or throw. The
//! model's JSON (facets, sections) is read as JS reads it: `${…}` writes
//! `String(value)`, `a || b` tests truthiness, and where CC calls a string
//! or array method on a value of another type the report fails with the
//! `TypeError` V8 throws there. `@cometix offset:` where JS's dynamic
//! typing produces garbage, this does not follow:
//! - a facet count that is a string, an array or an object is not added
//!   (CC's `+` would concatenate it into the count as text);
//! - a count or label keyed by an `Object.prototype` name (`constructor`,
//!   `toString`) counts and looks up as any other name (CC reads the
//!   inherited function: a count becomes text, a label lookup throws);
//! - a user message timestamp that does not parse is left out of the
//!   multi-clauding scan (CC sorts its `NaN` time with a comparator that is
//!   then inconsistent).
//!
//! JS strings are UTF-16: lengths and `slice` count code units, and a cut
//! through a surrogate pair leaves U+FFFD where CC keeps the lone half.
//! `toLocaleString()` writes numbers in en-US: what CC's native build (Bun)
//! always writes, whatever the locale, and what CC itself pins for the same
//! kind of number elsewhere (`utils/format.ts`, `utils/tokenBudget.ts`). Its
//! npm build on Node follows `LANG`.
//!
//! The file I/O CC awaits, yielding to its event loop between batches, runs
//! on blocking workers, so the executor awaiting the report (the REPL's
//! render loop, print's) keeps running.
//!
//! `@cometix offset:` the homespace collection (`coder`, `ssh` and `scp`
//! against Anthropic's internal workspaces) and the report upload (`ff cp`
//! to its internal S3 bucket) are internal infrastructure: their branches
//! and calls are written as CC's and never taken
//! ([`INTERNAL_INFRASTRUCTURE_PORTED`]).

use crate::types::logs::LogOption;
use crate::types::message::UserContent;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::errors::JsTypeError;
use crate::utils::process_env::{JsTruthy as _, ecmascript_object_entries};
use crate::utils::zod::{javascript_number_to_string, js_string, js_to_boolean, js_to_number};
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

// Model for facet extraction and summarization (Opus - best quality)
fn get_analysis_model() -> String {
    crate::utils::model::model::get_default_opus_model()
}

// Model for narrative insights (Opus - best quality)
fn get_insights_model() -> String {
    crate::utils::model::model::get_default_opus_model()
}

// ============================================================================
// Homespace Data Collection
// ============================================================================

/// `@cometix offset:` whether the internal audience's infrastructure branches
/// run (the homespace collection and the S3 upload; module docs). They do
/// not: each such `USER_TYPE === 'ant'` branch is guarded by this as well.
const INTERNAL_INFRASTRUCTURE_PORTED: bool = false;

/// Maps to: CC `commands/insights.ts:54-57` `RemoteHostInfo`.
#[derive(Clone, Debug)]
pub struct RemoteHostInfo {
    pub name: String,
    pub session_count: f64,
}

/// Maps to: CC `:60-81` `getRunningRemoteHosts`: for the internal audience,
/// the workspaces `coder list -o json` reports running; for anyone else,
/// none.
async fn get_running_remote_hosts() -> Vec<String> {
    if !(INTERNAL_INFRASTRUCTURE_PORTED && has_internal_capability(InternalCapability::Commands)) {
        return Vec::new();
    }
    let output = crate::utils::exec_file_no_throw::exec_file_no_throw(
        "coder",
        &["list", "-o", "json"],
        std::time::Duration::from_millis(30000),
    );
    if output.code != 0 {
        return Vec::new();
    }
    let Ok(Value::Array(workspaces)) = serde_json::from_str::<Value>(&output.stdout) else {
        return Vec::new();
    };
    workspaces
        .iter()
        .filter(|w| w.pointer("/latest_build/status").and_then(Value::as_str) == Some("running"))
        .map(|w| template_string(w.get("name")))
        .collect()
}

/// Maps to: CC `:83-97` `getRemoteHostSessionCount`: for the internal
/// audience, the transcripts `find` counts in the workspace over `ssh`; for
/// anyone else, 0.
async fn get_remote_host_session_count(homespace: &str) -> f64 {
    if !(INTERNAL_INFRASTRUCTURE_PORTED && has_internal_capability(InternalCapability::Commands)) {
        return 0.0;
    }
    let output = crate::utils::exec_file_no_throw::exec_file_no_throw(
        "ssh",
        &[
            &format!("{homespace}.coder"),
            r#"find /root/.claude/projects -name "*.jsonl" 2>/dev/null | wc -l"#,
        ],
        std::time::Duration::from_millis(30000),
    );
    if output.code != 0 {
        return 0.0;
    }
    let count = crate::utils::string_utils::js_parse_int(
        crate::utils::string_utils::JsTrim::js_trim(output.stdout.as_str()),
        Some(10),
    );
    if count.is_nan() || count == 0.0 {
        0.0
    } else {
        count
    }
}

/// Maps to: CC `:99-184` `collectFromRemoteHost`: `{ copied, skipped }`. For
/// the internal audience, the workspace's projects folder is copied with
/// `scp` into a temp directory and its session files merged into `dest_dir`
/// as `<project>__<homespace>`, existing files skipped; for anyone else,
/// nothing. A temp directory that cannot be created throws, as CC's
/// `mkdtemp` does outside its `try`.
async fn collect_from_remote_host(homespace: &str, dest_dir: &Path) -> anyhow::Result<(f64, f64)> {
    let (mut copied, mut skipped) = (0.0, 0.0);
    if !(INTERNAL_INFRASTRUCTURE_PORTED && has_internal_capability(InternalCapability::Commands)) {
        return Ok((copied, skipped));
    }

    // Create temp directory
    let temp_dir = std::env::temp_dir().join(format!(
        "claude-hs-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    ));
    std::fs::create_dir(&temp_dir).map_err(|error| {
        crate::utils::fs_operations::native_fs_error(error, "mkdtemp", &temp_dir, None)
    })?;

    'collect: {
        // SCP the projects folder
        let scp_result = crate::utils::exec_file_no_throw::exec_file_no_throw(
            "scp",
            &[
                "-rq",
                &format!("{homespace}.coder:/root/.claude/projects/"),
                &temp_dir.to_string_lossy(),
            ],
            std::time::Duration::from_millis(300000),
        );
        if scp_result.code != 0 {
            // SCP failed
            break 'collect;
        }

        let projects_dir = temp_dir.join("projects");
        let Ok(project_dirents) = std::fs::read_dir(&projects_dir) else {
            break 'collect;
        };

        // Merge into destination
        for dirent in project_dirents.filter_map(Result::ok) {
            // Skip if not a directory
            if !dirent.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let dest_project_path = dest_dir.join(format!(
                "{}__{homespace}",
                dirent.file_name().to_string_lossy()
            ));
            // Directory may already exist
            let _ = std::fs::create_dir_all(&dest_project_path);

            // Copy session files (skip existing)
            let Ok(files) = std::fs::read_dir(dirent.path()) else {
                continue;
            };
            for file in files.filter_map(Result::ok) {
                if !file.file_name().to_string_lossy().ends_with(".jsonl") {
                    continue;
                }
                let dest_file = dest_project_path.join(file.file_name());
                // `COPYFILE_EXCL`: a destination that exists fails, and is
                // counted as skipped.
                let copy = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest_file)
                    .and_then(|mut dest| {
                        std::io::copy(&mut std::fs::File::open(file.path())?, &mut dest)
                    });
                if copy.is_ok() {
                    copied += 1.0;
                } else {
                    skipped += 1.0;
                }
            }
        }
    }

    // Ignore cleanup errors
    let _ = std::fs::remove_dir_all(&temp_dir);
    Ok((copied, skipped))
}

/// Maps to: CC `:186-221` `collectAllRemoteHostData`: every running
/// workspace's session count, and what was copied from those that have
/// sessions. Its `totalSkipped`, which its one caller does not read, is not
/// kept.
async fn collect_all_remote_host_data(dest_dir: &Path) -> anyhow::Result<RemoteStats> {
    if !has_internal_capability(InternalCapability::Commands) {
        return Ok(RemoteStats {
            hosts: Vec::new(),
            total_copied: 0.0,
        });
    }
    let r_hosts = get_running_remote_hosts().await;
    let mut result = Vec::new();
    let mut total_copied = 0.0;

    // Collect from all hosts in parallel (SCP per host can take seconds)
    let host_results = futures::future::join_all(r_hosts.iter().map(|hs| async move {
        let session_count = get_remote_host_session_count(hs).await;
        if session_count > 0.0 {
            let (copied, _skipped) = collect_from_remote_host(hs, dest_dir).await?;
            return anyhow::Ok((hs.clone(), session_count, copied));
        }
        Ok((hs.clone(), session_count, 0.0))
    }))
    .await;

    for host_result in host_results {
        let (name, session_count, copied) = host_result?;
        result.push(RemoteHostInfo {
            name,
            session_count,
        });
        total_copied += copied;
    }

    Ok(RemoteStats {
        hosts: result,
        total_copied,
    })
}

/// Maps to: CC `generateUsageReport`'s `remoteStats` (`:2802`):
/// `{ hosts, totalCopied }`.
#[derive(Clone, Debug)]
pub struct RemoteStats {
    pub hosts: Vec<RemoteHostInfo>,
    pub total_copied: f64,
}

// ============================================================================
// Types
// ============================================================================

/// Maps to: CC `:228-258` `SessionMeta`, as `session-meta/<id>.json` holds
/// it; JS numbers are `f64`. A message hour is `Some(NaN)` for a timestamp
/// that does not parse (`getHours()` of an invalid `Date`), which the file
/// holds as `null` and reads back as `None`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionMeta {
    pub session_id: String,
    pub project_path: String,
    pub start_time: String,
    pub duration_minutes: f64,
    pub user_message_count: f64,
    pub assistant_message_count: f64,
    pub tool_counts: IndexMap<String, f64>,
    pub languages: IndexMap<String, f64>,
    pub git_commits: f64,
    pub git_pushes: f64,
    pub input_tokens: f64,
    pub output_tokens: f64,
    pub first_prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    // New stats
    pub user_interruptions: f64,
    pub user_response_times: Vec<f64>,
    pub tool_errors: f64,
    pub tool_error_categories: IndexMap<String, f64>,
    pub uses_task_agent: bool,
    pub uses_mcp: bool,
    pub uses_web_search: bool,
    pub uses_web_fetch: bool,
    // Additional stats
    pub lines_added: f64,
    pub lines_removed: f64,
    pub files_modified: f64,
    pub message_hours: Vec<Option<f64>>,
    // ISO timestamps for multi-clauding detection
    pub user_message_timestamps: Vec<String>,
}

/// Maps to: CC `:260-273` `SessionFacets`: the model's JSON object as
/// [`is_valid_session_facets`] lets it through, with `session_id` set.
pub type SessionFacets = serde_json::Map<String, Value>;

/// Maps to: CC `AggregatedData.date_range` (`:279`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct DateRange {
    pub start: String,
    pub end: String,
}

/// Maps to: CC `AggregatedData.session_summaries` (`:296-301`).
#[derive(Clone, Debug, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub date: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
}

/// Maps to: CC `AggregatedData.multi_clauding` (`:321-325`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct MultiClauding {
    pub overlap_events: f64,
    pub sessions_involved: f64,
    pub user_messages_during: f64,
}

/// Maps to: CC `:275-326` `AggregatedData`, its fields in the order
/// `aggregateData` creates them; `total_sessions_scanned` is set after.
#[derive(Clone, Debug, Default, Serialize)]
pub struct AggregatedData {
    pub total_sessions: f64,
    pub sessions_with_facets: f64,
    pub date_range: DateRange,
    pub total_messages: f64,
    pub total_duration_hours: f64,
    pub total_input_tokens: f64,
    pub total_output_tokens: f64,
    pub tool_counts: IndexMap<String, f64>,
    pub languages: IndexMap<String, f64>,
    pub git_commits: f64,
    pub git_pushes: f64,
    pub projects: IndexMap<String, f64>,
    pub goal_categories: IndexMap<String, f64>,
    pub outcomes: IndexMap<String, f64>,
    pub satisfaction: IndexMap<String, f64>,
    pub helpfulness: IndexMap<String, f64>,
    pub session_types: IndexMap<String, f64>,
    pub friction: IndexMap<String, f64>,
    pub success: IndexMap<String, f64>,
    pub session_summaries: Vec<SessionSummary>,
    // New aggregated stats
    pub total_interruptions: f64,
    pub total_tool_errors: f64,
    pub tool_error_categories: IndexMap<String, f64>,
    pub user_response_times: Vec<f64>,
    pub median_response_time: f64,
    pub avg_response_time: f64,
    pub sessions_using_task_agent: f64,
    pub sessions_using_mcp: f64,
    pub sessions_using_web_search: f64,
    pub sessions_using_web_fetch: f64,
    // Additional stats from Python reference
    pub total_lines_added: f64,
    pub total_lines_removed: f64,
    pub total_files_modified: f64,
    pub days_active: f64,
    pub messages_per_day: f64,
    // Hour of day for each user message (for time of day chart)
    pub message_hours: Vec<Option<f64>>,
    // Multi-clauding stats (matching Python reference)
    pub multi_clauding: MultiClauding,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_sessions_scanned: Option<f64>,
}

// ============================================================================
// Constants
// ============================================================================

/// Maps to: CC `:332-349` `EXTENSION_TO_LANGUAGE`.
const EXTENSION_TO_LANGUAGE: &[(&str, &str)] = &[
    (".ts", "TypeScript"),
    (".tsx", "TypeScript"),
    (".js", "JavaScript"),
    (".jsx", "JavaScript"),
    (".py", "Python"),
    (".rb", "Ruby"),
    (".go", "Go"),
    (".rs", "Rust"),
    (".java", "Java"),
    (".md", "Markdown"),
    (".json", "JSON"),
    (".yaml", "YAML"),
    (".yml", "YAML"),
    (".sh", "Shell"),
    (".css", "CSS"),
    (".html", "HTML"),
];

/// Maps to: CC `:351-416` `LABEL_MAP`: label map for cleaning up category
/// names (matching Python reference).
const LABEL_MAP: &[(&str, &str)] = &[
    // Goal categories
    ("debug_investigate", "Debug/Investigate"),
    ("implement_feature", "Implement Feature"),
    ("fix_bug", "Fix Bug"),
    ("write_script_tool", "Write Script/Tool"),
    ("refactor_code", "Refactor Code"),
    ("configure_system", "Configure System"),
    ("create_pr_commit", "Create PR/Commit"),
    ("analyze_data", "Analyze Data"),
    ("understand_codebase", "Understand Codebase"),
    ("write_tests", "Write Tests"),
    ("write_docs", "Write Docs"),
    ("deploy_infra", "Deploy/Infra"),
    ("warmup_minimal", "Cache Warmup"),
    // Success factors
    ("fast_accurate_search", "Fast/Accurate Search"),
    ("correct_code_edits", "Correct Code Edits"),
    ("good_explanations", "Good Explanations"),
    ("proactive_help", "Proactive Help"),
    ("multi_file_changes", "Multi-file Changes"),
    ("handled_complexity", "Multi-file Changes"),
    ("good_debugging", "Good Debugging"),
    // Friction types
    ("misunderstood_request", "Misunderstood Request"),
    ("wrong_approach", "Wrong Approach"),
    ("buggy_code", "Buggy Code"),
    ("user_rejected_action", "User Rejected Action"),
    ("claude_got_blocked", "Claude Got Blocked"),
    ("user_stopped_early", "User Stopped Early"),
    ("wrong_file_or_location", "Wrong File/Location"),
    ("excessive_changes", "Excessive Changes"),
    ("slow_or_verbose", "Slow/Verbose"),
    ("tool_failed", "Tool Failed"),
    ("user_unclear", "User Unclear"),
    ("external_issue", "External Issue"),
    // Satisfaction labels
    ("frustrated", "Frustrated"),
    ("dissatisfied", "Dissatisfied"),
    ("likely_satisfied", "Likely Satisfied"),
    ("satisfied", "Satisfied"),
    ("happy", "Happy"),
    ("unsure", "Unsure"),
    ("neutral", "Neutral"),
    ("delighted", "Delighted"),
    // Session types
    ("single_task", "Single Task"),
    ("multi_task", "Multi Task"),
    ("iterative_refinement", "Iterative Refinement"),
    ("exploration", "Exploration"),
    ("quick_question", "Quick Question"),
    // Outcomes
    ("fully_achieved", "Fully Achieved"),
    ("mostly_achieved", "Mostly Achieved"),
    ("partially_achieved", "Partially Achieved"),
    ("not_achieved", "Not Achieved"),
    ("unclear_from_transcript", "Unclear"),
    // Helpfulness
    ("unhelpful", "Unhelpful"),
    ("slightly_helpful", "Slightly Helpful"),
    ("moderately_helpful", "Moderately Helpful"),
    ("very_helpful", "Very Helpful"),
    ("essential", "Essential"),
];

// Read when called, not at module scope: the config home is memoized and
// reads the environment, and entrypoints may set CLAUDE_CONFIG_DIR first.
fn get_data_dir() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("usage-data")
}
fn get_facets_dir() -> PathBuf {
    get_data_dir().join("facets")
}
fn get_session_meta_dir() -> PathBuf {
    get_data_dir().join("session-meta")
}

/// Maps to: CC `:430-456` `FACET_EXTRACTION_PROMPT`.
const FACET_EXTRACTION_PROMPT: &str = r#"Analyze this Claude Code session and extract structured facets.

CRITICAL GUIDELINES:

1. **goal_categories**: Count ONLY what the USER explicitly asked for.
   - DO NOT count Claude's autonomous codebase exploration
   - DO NOT count work Claude decided to do on its own
   - ONLY count when user says "can you...", "please...", "I need...", "let's..."

2. **user_satisfaction_counts**: Base ONLY on explicit user signals.
   - "Yay!", "great!", "perfect!" → happy
   - "thanks", "looks good", "that works" → satisfied
   - "ok, now let's..." (continuing without complaint) → likely_satisfied
   - "that's not right", "try again" → dissatisfied
   - "this is broken", "I give up" → frustrated

3. **friction_counts**: Be specific about what went wrong.
   - misunderstood_request: Claude interpreted incorrectly
   - wrong_approach: Right goal, wrong solution method
   - buggy_code: Code didn't work correctly
   - user_rejected_action: User said no/stop to a tool call
   - excessive_changes: Over-engineered or changed too much

4. If very short or just warmup, use warmup_minimal for goal_category

SESSION:
"#;

// ============================================================================
// JS value reads
// ============================================================================

/// JS `Math.round`: the nearest integer, halves toward +∞.
fn math_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// `str.slice(0, end)`, counting UTF-16 code units.
fn js_slice_to(text: &str, end: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(end).collect::<Vec<_>>())
}

/// A JS `Date`'s time value as ms from the epoch; `LogOption`'s dates are
/// `SystemTime`s.
fn time_value(time: std::time::SystemTime) -> f64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_millis() as f64,
        Err(before) => -(before.duration().as_millis() as f64),
    }
}

/// `new Date(timestamp).getTime()` of a transcript timestamp; `NaN` where
/// it does not parse.
fn parse_time(timestamp: &str) -> f64 {
    crate::utils::js_date::parse_date(timestamp)
        .map_or(f64::NAN, |date| date.timestamp_millis() as f64)
}

/// `${value}` of a property read from the model's JSON: `undefined` for a
/// missing one, `String(value)` otherwise.
fn template_string(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), js_string)
}

/// `value.key` on the model's JSON: a property of an object, `undefined`
/// on any other value but `null`, where JS throws.
fn js_get<'a>(value: &'a Value, key: &str) -> anyhow::Result<Option<&'a Value>> {
    match value {
        Value::Object(object) => Ok(object.get(key)),
        Value::Null => Err(JsTypeError::new(format!(
            "Cannot read properties of null (reading '{key}')"
        ))
        .into()),
        _ => Ok(None),
    }
}

/// `a || b` over two reads of the model's JSON.
fn js_or<'a>(value: Option<&'a Value>, fallback: &'a Value) -> &'a Value {
    value
        .filter(|value| js_to_boolean(value))
        .unwrap_or(fallback)
}

/// `escapeHtml(value)` (`escapeXmlAttr`) of a value from the model's JSON:
/// a string is escaped; anything else throws in `escapeXml`'s `s.replace`.
fn escape_html(value: Option<&Value>) -> anyhow::Result<String> {
    match value {
        Some(Value::String(text)) => Ok(crate::utils::xml::escape_xml_attr(text)),
        None => Err(JsTypeError::new(
            "Cannot read properties of undefined (reading 'replace')".to_string(),
        )
        .into()),
        Some(Value::Null) => Err(JsTypeError::new(
            "Cannot read properties of null (reading 'replace')".to_string(),
        )
        .into()),
        Some(_) => Err(JsTypeError::new("s.replace is not a function".to_string()).into()),
    }
}

/// `items.length > 0` followed by `items.map(…)`, `items` read from the
/// model's JSON: an array's elements; a string or an object whose `length`
/// is above 0 has no `map` and throws; anything else has none.
fn js_nonempty_items<'a>(
    value: Option<&'a Value>,
    expression: &str,
) -> anyhow::Result<&'a [Value]> {
    let length = match value {
        Some(Value::Array(items)) => return Ok(items),
        Some(Value::String(text)) => text.encode_utf16().count() as f64,
        Some(Value::Object(object)) => object.get("length").map_or(f64::NAN, js_to_number),
        _ => f64::NAN,
    };
    if length > 0.0 {
        return Err(JsTypeError::new(format!("{expression}.map is not a function")).into());
    }
    Ok(&[])
}

/// `items?.map(…)` (or a truthy `items` mapped), `items` read from the
/// model's JSON: `None` for a missing or `null` value, an array's elements,
/// and a throw for anything else, which has no `map`.
fn js_map_items<'a>(
    value: Option<&'a Value>,
    expression: &str,
) -> anyhow::Result<Option<&'a [Value]>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => Ok(Some(items)),
        Some(_) => Err(JsTypeError::new(format!("{expression} is not a function")).into()),
    }
}

// ============================================================================
// Helper Functions
// ============================================================================

/// Maps to: CC `:462-465` `getLanguageFromPath`, by Node's `extname`.
fn get_language_from_path(file_path: &str) -> Option<&'static str> {
    let ext = crate::utils::fs_operations::native::extname(Path::new(file_path))
        .to_string_lossy()
        .to_lowercase();
    EXTENSION_TO_LANGUAGE
        .iter()
        .find(|(extension, _)| *extension == ext)
        .map(|(_, language)| *language)
}

/// Maps to: CC `:467-489`, what `extractToolStats` returns.
struct ToolStats {
    tool_counts: IndexMap<String, f64>,
    languages: IndexMap<String, f64>,
    git_commits: f64,
    git_pushes: f64,
    input_tokens: f64,
    output_tokens: f64,
    // New stats
    user_interruptions: f64,
    user_response_times: Vec<f64>,
    tool_errors: f64,
    tool_error_categories: IndexMap<String, f64>,
    uses_task_agent: bool,
    uses_mcp: bool,
    uses_web_search: bool,
    uses_web_fetch: bool,
    // Additional stats
    lines_added: f64,
    lines_removed: f64,
    files_modified: IndexSet<String>,
    message_hours: Vec<Option<f64>>,
    // ISO timestamps for multi-clauding detection
    user_message_timestamps: Vec<String>,
}

/// Whether a user message's content is an actual human message (has text)
/// rather than only tool results, matching the Python reference
/// (`:597-609`, `:752-763`): non-blank string content, or a text block.
fn is_human_message_content(content: Option<&Value>) -> bool {
    match content {
        Some(Value::String(content)) => {
            !crate::utils::string_utils::JsTrim::js_trim(content.as_str()).is_empty()
        }
        Some(Value::Array(blocks)) => blocks.iter().any(|block| {
            block.get("type").and_then(Value::as_str) == Some("text") && block.get("text").is_some()
        }),
        _ => false,
    }
}

/// Maps to: CC `:467-728` `extractToolStats`. `@cometix offset:` counts keyed
/// by an `Object.prototype` name count as any other (module docs).
fn extract_tool_stats(log: &LogOption) -> ToolStats {
    let mut stats = ToolStats {
        tool_counts: IndexMap::new(),
        languages: IndexMap::new(),
        git_commits: 0.0,
        git_pushes: 0.0,
        input_tokens: 0.0,
        output_tokens: 0.0,
        user_interruptions: 0.0,
        user_response_times: Vec::new(),
        tool_errors: 0.0,
        tool_error_categories: IndexMap::new(),
        uses_task_agent: false,
        uses_mcp: false,
        uses_web_search: false,
        uses_web_fetch: false,
        lines_added: 0.0,
        lines_removed: 0.0,
        files_modified: IndexSet::new(),
        message_hours: Vec::new(),
        user_message_timestamps: Vec::new(),
    };
    let mut last_assistant_timestamp: Option<&str> = None;

    for msg in &log.messages {
        // Get message timestamp for response time calculation
        let msg_timestamp = msg.get("timestamp").and_then(Value::as_str).truthy();
        let message = msg.get("message").filter(|message| js_to_boolean(message));
        let msg_type = msg.get("type").and_then(Value::as_str);

        if let (Some("assistant"), Some(message)) = (msg_type, message) {
            // Track timestamp for response time calculation
            if let Some(timestamp) = msg_timestamp {
                last_assistant_timestamp = Some(timestamp);
            }

            if let Some(usage) = message.get("usage").filter(|usage| js_to_boolean(usage)) {
                stats.input_tokens += usage
                    .get("input_tokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                stats.output_tokens += usage
                    .get("output_tokens")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
            }

            if let Some(Value::Array(content)) = message.get("content") {
                for block in content {
                    if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                        continue;
                    }
                    let Some(tool_name) = block.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    *stats
                        .tool_counts
                        .entry(tool_name.to_string())
                        .or_insert(0.0) += 1.0;

                    // Check for special tool usage
                    if tool_name == crate::tools::agent_tool::constants::AGENT_TOOL_NAME
                        || tool_name == crate::tools::agent_tool::constants::LEGACY_AGENT_TOOL_NAME
                    {
                        stats.uses_task_agent = true;
                    }
                    if tool_name.starts_with("mcp__") {
                        stats.uses_mcp = true;
                    }
                    if tool_name == "WebSearch" {
                        stats.uses_web_search = true;
                    }
                    if tool_name == "WebFetch" {
                        stats.uses_web_fetch = true;
                    }

                    let Some(input) = block.get("input").filter(|input| js_to_boolean(input))
                    else {
                        continue;
                    };
                    let string_field =
                        |key: &str| input.get(key).and_then(Value::as_str).unwrap_or("");

                    let file_path = string_field("file_path");
                    if !file_path.is_empty() {
                        if let Some(lang) = get_language_from_path(file_path) {
                            *stats.languages.entry(lang.to_string()).or_insert(0.0) += 1.0;
                        }
                        // Track files modified by Edit/Write tools
                        if tool_name == "Edit" || tool_name == "Write" {
                            stats.files_modified.insert(file_path.to_string());
                        }
                    }

                    if tool_name == "Edit" {
                        let old_string = string_field("old_string");
                        let new_string = string_field("new_string");
                        for change in crate::utils::jsdiff::diff_lines(old_string, new_string) {
                            if change.added {
                                stats.lines_added += change.count as f64;
                            }
                            if change.removed {
                                stats.lines_removed += change.count as f64;
                            }
                        }
                    }

                    // Track lines from Write tool (all added)
                    if tool_name == "Write" {
                        let write_content = string_field("content");
                        if !write_content.is_empty() {
                            stats.lines_added += crate::utils::string_utils::count_char_in_string(
                                write_content,
                                "\n",
                                0,
                            ) as f64
                                + 1.0;
                        }
                    }

                    let command = string_field("command");
                    if command.contains("git commit") {
                        stats.git_commits += 1.0;
                    }
                    if command.contains("git push") {
                        stats.git_pushes += 1.0;
                    }
                }
            }
        }

        // Check user messages
        if let (Some("user"), Some(message)) = (msg_type, message) {
            let content = message.get("content");

            // Only track message hours and response times for actual human
            // messages.
            if is_human_message_content(content) {
                // Track message hour for time-of-day analysis and timestamp
                // for multi-clauding.
                if let Some(timestamp) = msg_timestamp {
                    // Local hour 0-23
                    let hour =
                        crate::utils::js_date::parse_date(timestamp).map_or(f64::NAN, |date| {
                            use chrono::Timelike as _;
                            f64::from(date.with_timezone(&chrono::Local).hour())
                        });
                    stats.message_hours.push(Some(hour));
                    // Collect timestamp for multi-clauding detection
                    // (matching Python)
                    stats.user_message_timestamps.push(timestamp.to_string());
                }

                // Calculate response time (time from last assistant message
                // to this user message). Only count gaps > 2 seconds (real
                // user think time, not tool results).
                if let (Some(assistant_timestamp), Some(timestamp)) =
                    (last_assistant_timestamp, msg_timestamp)
                {
                    let response_time_sec =
                        (parse_time(timestamp) - parse_time(assistant_timestamp)) / 1000.0;
                    // Only count reasonable response times (2s-1 hour)
                    // matching Python
                    if response_time_sec > 2.0 && response_time_sec < 3600.0 {
                        stats.user_response_times.push(response_time_sec);
                    }
                }
            }

            // Process tool results (for error tracking)
            if let Some(Value::Array(blocks)) = content {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result")
                        || block.get("content").is_none()
                    {
                        continue;
                    }
                    // Count and categorize tool errors (matching Python
                    // reference logic)
                    if !block.get("is_error").is_some_and(js_to_boolean) {
                        continue;
                    }
                    stats.tool_errors += 1.0;
                    let mut category = "Other";
                    if let Some(result_content) = block.get("content").and_then(Value::as_str) {
                        let lower_content = result_content.to_lowercase();
                        if lower_content.contains("exit code") {
                            category = "Command Failed";
                        } else if lower_content.contains("rejected")
                            || lower_content.contains("doesn't want")
                        {
                            category = "User Rejected";
                        } else if lower_content.contains("string to replace not found")
                            || lower_content.contains("no changes")
                        {
                            category = "Edit Failed";
                        } else if lower_content.contains("modified since read") {
                            category = "File Changed";
                        } else if lower_content.contains("exceeds maximum")
                            || lower_content.contains("too large")
                        {
                            category = "File Too Large";
                        } else if lower_content.contains("file not found")
                            || lower_content.contains("does not exist")
                        {
                            category = "File Not Found";
                        }
                    }
                    *stats
                        .tool_error_categories
                        .entry(category.to_string())
                        .or_insert(0.0) += 1.0;
                }
            }

            // Check for interruptions (matching Python reference)
            let interrupted = match content {
                Some(Value::String(content)) => content.contains("[Request interrupted by user"),
                Some(Value::Array(blocks)) => blocks.iter().any(|block| {
                    block.get("type").and_then(Value::as_str) == Some("text")
                        && block
                            .get("text")
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.contains("[Request interrupted by user"))
                }),
                _ => false,
            };
            if interrupted {
                stats.user_interruptions += 1.0;
            }
        }
    }

    stats
}

/// Maps to: CC `:730-735` `hasValidDates`. `LogOption` keeps its dates as
/// `SystemTime`s, which cannot hold an invalid `Date`, so validity is read
/// where `loadAllLogsFromSessionFile` takes them from: the first message's
/// timestamp (`created`) and the leaf's, the log's `date` (`modified`).
fn has_valid_dates(log: &LogOption) -> bool {
    let first_message_time = log
        .messages
        .first()
        .and_then(|message| message.get("timestamp"))
        .and_then(Value::as_str)
        .map_or(f64::NAN, parse_time);
    !first_message_time.is_nan() && !parse_time(&log.date).is_nan()
}

/// Maps to: CC `:737-801` `logToSessionMeta`.
fn log_to_session_meta(log: &LogOption) -> SessionMeta {
    let stats = extract_tool_stats(log);
    let session_id = crate::utils::session_storage::get_session_id_from_log(log)
        .filter(|session_id| !session_id.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    // A valid date (`hasValidDates`) is always within the `Date` range.
    let start_time =
        crate::utils::js_date::date_to_iso_string(time_value(log.created)).unwrap_or_default();
    let duration_minutes =
        math_round((time_value(log.modified) - time_value(log.created)) / 1000.0 / 60.0);

    let mut user_message_count = 0.0;
    let mut assistant_message_count = 0.0;
    for msg in &log.messages {
        let msg_type = msg.get("type").and_then(Value::as_str);
        if msg_type == Some("assistant") {
            assistant_message_count += 1.0;
        }
        // Only count user messages that have actual text content (human
        // messages), not just tool_result messages (matching Python
        // reference).
        if msg_type == Some("user")
            && let Some(message) = msg.get("message").filter(|message| js_to_boolean(message))
            && is_human_message_content(message.get("content"))
        {
            user_message_count += 1.0;
        }
    }

    SessionMeta {
        session_id,
        project_path: log.project_path.clone().unwrap_or_default(),
        start_time,
        duration_minutes,
        user_message_count,
        assistant_message_count,
        tool_counts: stats.tool_counts,
        languages: stats.languages,
        git_commits: stats.git_commits,
        git_pushes: stats.git_pushes,
        input_tokens: stats.input_tokens,
        output_tokens: stats.output_tokens,
        first_prompt: log.first_prompt.clone(),
        summary: log.summary.clone(),
        // New stats
        user_interruptions: stats.user_interruptions,
        user_response_times: stats.user_response_times,
        tool_errors: stats.tool_errors,
        tool_error_categories: stats.tool_error_categories,
        uses_task_agent: stats.uses_task_agent,
        uses_mcp: stats.uses_mcp,
        uses_web_search: stats.uses_web_search,
        uses_web_fetch: stats.uses_web_fetch,
        // Additional stats
        lines_added: stats.lines_added,
        lines_removed: stats.lines_removed,
        files_modified: stats.files_modified.len() as f64,
        message_hours: stats.message_hours,
        user_message_timestamps: stats.user_message_timestamps,
    }
}

/// Maps to: CC `:807-829` `deduplicateSessionBranches`: of the branches of
/// one session, which `loadAllLogsFromSessionFile` loads as one log per
/// leaf sharing the root (so their durations overlap), the one with the
/// most user messages, ties going to the longest; in first-seen order.
pub fn deduplicate_session_branches(
    entries: Vec<(LogOption, SessionMeta)>,
) -> Vec<(LogOption, SessionMeta)> {
    let mut best_by_session: IndexMap<String, (LogOption, SessionMeta)> = IndexMap::new();
    for entry in entries {
        let id = entry.1.session_id.clone();
        let replace = match best_by_session.get(&id) {
            None => true,
            Some((_, existing)) => {
                entry.1.user_message_count > existing.user_message_count
                    || (entry.1.user_message_count == existing.user_message_count
                        && entry.1.duration_minutes > existing.duration_minutes)
            }
        };
        if replace {
            best_by_session.insert(id, entry);
        }
    }
    best_by_session.into_values().collect()
}

/// Maps to: CC `:831-868` `formatTranscriptForFacets`.
fn format_transcript_for_facets(log: &LogOption) -> String {
    let mut lines = Vec::new();
    let meta = log_to_session_meta(log);

    lines.push(format!("Session: {}", js_slice_to(&meta.session_id, 8)));
    lines.push(format!("Date: {}", meta.start_time));
    lines.push(format!("Project: {}", meta.project_path));
    lines.push(format!(
        "Duration: {} min",
        javascript_number_to_string(meta.duration_minutes)
    ));
    lines.push(String::new());

    for msg in &log.messages {
        let Some(message) = msg.get("message").filter(|message| js_to_boolean(message)) else {
            continue;
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("user") => match message.get("content") {
                Some(Value::String(content)) => {
                    lines.push(format!("[User]: {}", js_slice_to(content, 500)));
                }
                Some(Value::Array(blocks)) => {
                    for block in blocks {
                        if block.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(text) = block.get("text").and_then(Value::as_str)
                        {
                            lines.push(format!("[User]: {}", js_slice_to(text, 500)));
                        }
                    }
                }
                _ => {}
            },
            Some("assistant") => {
                if let Some(Value::Array(blocks)) = message.get("content") {
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = block.get("text").and_then(Value::as_str) {
                                    lines.push(format!("[Assistant]: {}", js_slice_to(text, 300)));
                                }
                            }
                            Some("tool_use") => {
                                if let Some(name) = block.get("name") {
                                    lines.push(format!("[Tool: {}]", js_string(name)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }

    lines.join("\n")
}

/// Maps to: CC `:870-879` `SUMMARIZE_CHUNK_PROMPT`.
const SUMMARIZE_CHUNK_PROMPT: &str = r#"Summarize this portion of a Claude Code session transcript. Focus on:
1. What the user asked for
2. What Claude did (tools used, files modified)
3. Any friction or issues
4. The outcome

Keep it concise - 3-5 sentences. Preserve specific details like file names, error messages, and user feedback.

TRANSCRIPT CHUNK:
"#;

/// The text of `queryWithModel`'s reply (`extractTextContent(content)`).
/// The port hands an API error back as `Err`, which CC returns as an
/// assistant message saying the error; anything else is a throw.
fn query_reply_text(
    reply: anyhow::Result<crate::types::message::AssistantMessage>,
) -> anyhow::Result<String> {
    let message = match reply {
        Ok(message) => message,
        Err(error) => {
            match error.downcast::<crate::services::api::claude::QueryModelApiErrorMessage>() {
                Ok(api_error) => api_error.0.to_assistant_message(),
                Err(error) => return Err(error),
            }
        }
    };
    Ok(message
        .content
        .into_iter()
        .filter_map(|content| match content {
            crate::types::message::AssistantContent::Text(text) => Some(text.text),
            _ => None,
        })
        .collect())
}

/// The options CC's `queryWithModel` calls here pass (`:887-895`,
/// `:1030-1038`, `:1581-1589`).
fn query_options(model: String, max_output_tokens: u32) -> crate::services::api::claude::Options {
    let mut options = crate::services::api::claude::Options::new(model, "insights".to_string());
    options.agents = Vec::new();
    options.is_non_interactive_session = true;
    options.has_append_system_prompt = false;
    options.mcp_tools = Vec::new();
    options.max_output_tokens_override = Some(max_output_tokens);
    options
}

/// Maps to: CC `:881-904` `summarizeTranscriptChunk`: the reply, or on an
/// empty one or an error the chunk's first 2000 code units.
async fn summarize_transcript_chunk(chunk: String) -> String {
    let reply = crate::services::api::claude::query_with_model(
        &Vec::new(),
        &format!("{SUMMARIZE_CHUNK_PROMPT}{chunk}"),
        None,
        &query_options(get_analysis_model(), 500),
    )
    .await;
    match query_reply_text(reply) {
        Ok(text) if !text.is_empty() => text,
        // On error, just return truncated chunk
        _ => js_slice_to(&chunk, 2000),
    }
}

/// Maps to: CC `:906-939` `formatTranscriptWithSummarization`: the
/// transcript as it is up to 30k code units; a longer one in 25k chunks,
/// summarized in parallel under the session header.
async fn format_transcript_with_summarization(log: &LogOption) -> String {
    let full_transcript = format_transcript_for_facets(log);
    let units = full_transcript.encode_utf16().collect::<Vec<_>>();

    // If under 30k chars, use as-is
    if units.len() <= 30000 {
        return full_transcript;
    }

    // For long transcripts, split into chunks and summarize in parallel
    const CHUNK_SIZE: usize = 25000;
    let chunks = units
        .chunks(CHUNK_SIZE)
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>();
    let chunk_count = chunks.len();

    // Summarize all chunks in parallel
    let summaries =
        futures::future::join_all(chunks.into_iter().map(summarize_transcript_chunk)).await;

    // Combine summaries with session header
    let meta = log_to_session_meta(log);
    let header = [
        format!("Session: {}", js_slice_to(&meta.session_id, 8)),
        format!("Date: {}", meta.start_time),
        format!("Project: {}", meta.project_path),
        format!(
            "Duration: {} min",
            javascript_number_to_string(meta.duration_minutes)
        ),
        format!("[Long session - {chunk_count} parts summarized]"),
        String::new(),
    ]
    .join("\n");

    header + &summaries.join("\n\n---\n\n")
}

/// `readFile(path, 'utf-8')` then `jsonParse`, as the cache readers do, with
/// the parsed value projected into the JSON carrier.
fn read_json_file(path: &Path) -> Option<Value> {
    let content = std::fs::read(path).ok()?;
    let content = String::from_utf8_lossy(&content);
    crate::utils::slow_operations::json_parse(&content)
        .ok()
        .map(|parsed| parsed.to_json())
}

/// `writeFile(path, content, { encoding: 'utf-8', mode: 0o600 })`: the
/// mode applies to a file it creates. Errors carry Node's text.
fn write_private_file(path: &Path, content: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| crate::utils::fs_operations::native_fs_error(error, "open", path, None))?;
    file.write_all(content.as_bytes()).map_err(|error| {
        crate::utils::fs_operations::native_fs_error(error, "write", path, None)
    })?;
    Ok(())
}

/// Maps to: CC `:941-961` `loadCachedFacets`. `@cometix offset:` a file that
/// fails validation is ignored, not deleted (module docs).
fn load_cached_facets(session_id: &str) -> Option<SessionFacets> {
    let facet_path = get_facets_dir().join(format!("{session_id}.json"));
    let parsed = read_json_file(&facet_path)?;
    if !is_valid_session_facets(&parsed) {
        return None;
    }
    match parsed {
        Value::Object(facets) => Some(facets),
        _ => None,
    }
}

/// Maps to: CC `:963-974` `saveFacets`.
fn save_facets(facets: &SessionFacets) -> anyhow::Result<()> {
    // Directory may already exist
    let _ = std::fs::create_dir_all(get_facets_dir());
    let facet_path = get_facets_dir().join(format!(
        "{}.json",
        template_string(facets.get("session_id"))
    ));
    write_private_file(
        &facet_path,
        &crate::utils::slow_operations::json_stringify(&Value::Object(facets.clone()), 2),
    )
}

/// Maps to: CC `:976-986` `loadCachedSessionMeta`. `@cometix offset:` a
/// file without the shape CC writes reads as absent (module docs).
fn load_cached_session_meta(session_id: &str) -> Option<SessionMeta> {
    let meta_path = get_session_meta_dir().join(format!("{session_id}.json"));
    serde_json::from_value(read_json_file(&meta_path)?).ok()
}

/// Maps to: CC `:988-999` `saveSessionMeta`.
fn save_session_meta(meta: &SessionMeta) -> anyhow::Result<()> {
    // Directory may already exist
    let _ = std::fs::create_dir_all(get_session_meta_dir());
    let meta_path = get_session_meta_dir().join(format!("{}.json", meta.session_id));
    write_private_file(
        &meta_path,
        &crate::utils::slow_operations::json_stringify(&serde_json::to_value(meta)?, 2),
    )
}

/// The first `{` through the last `}` of a reply (`text.match(/\{[\s\S]*\}/)`).
static JSON_OBJECT_PATTERN: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"\{[\s\S]*\}").expect("valid JSON object pattern"));

/// Maps to: CC `:1001-1055` `extractFacetsFromAPI`: the facets of the
/// model's JSON reply, or `None` when it holds none, fails validation, or
/// the request or the parse fails (logged).
async fn extract_facets_from_api(log: &LogOption, session_id: &str) -> Option<SessionFacets> {
    let attempt = async {
        // Use summarization for long transcripts
        let transcript = format_transcript_with_summarization(log).await;

        // Build prompt asking for JSON directly (no tool use)
        let json_prompt = format!(
            r#"{FACET_EXTRACTION_PROMPT}{transcript}

RESPOND WITH ONLY A VALID JSON OBJECT matching this schema:
{{
  "underlying_goal": "What the user fundamentally wanted to achieve",
  "goal_categories": {{"category_name": count, ...}},
  "outcome": "fully_achieved|mostly_achieved|partially_achieved|not_achieved|unclear_from_transcript",
  "user_satisfaction_counts": {{"level": count, ...}},
  "claude_helpfulness": "unhelpful|slightly_helpful|moderately_helpful|very_helpful|essential",
  "session_type": "single_task|multi_task|iterative_refinement|exploration|quick_question",
  "friction_counts": {{"friction_type": count, ...}},
  "friction_detail": "One sentence describing friction or empty",
  "primary_success": "none|fast_accurate_search|correct_code_edits|good_explanations|proactive_help|multi_file_changes|good_debugging",
  "brief_summary": "One sentence: what user wanted and whether they got it"
}}"#
        );

        let reply = crate::services::api::claude::query_with_model(
            &Vec::new(),
            &json_prompt,
            None,
            &query_options(get_analysis_model(), 4096),
        )
        .await;
        let text = query_reply_text(reply)?;

        // Parse JSON from response
        let Some(json_match) = JSON_OBJECT_PATTERN.find(&text) else {
            return anyhow::Ok(None);
        };

        let parsed =
            crate::utils::slow_operations::json_parse(&text[json_match.range()])?.to_json();
        if !is_valid_session_facets(&parsed) {
            return Ok(None);
        }
        let Value::Object(mut facets) = parsed else {
            return Ok(None);
        };
        facets.insert(
            "session_id".to_string(),
            Value::String(session_id.to_string()),
        );
        Ok(Some(facets))
    };
    match attempt.await {
        Ok(facets) => facets,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
                "Facet extraction failed: {}",
                crate::utils::errors::js_error_name_and_message(&error).1
            )));
            None
        }
    }
}

/// Maps to: CC `:1062-1143` `detectMultiClauding`: sessions used
/// concurrently, the pattern session1 → session2 → session1 within a
/// 30-minute sliding window. `@cometix offset:` a timestamp that does not
/// parse is left out (CC sorts its `NaN` time with a comparator that is then
/// inconsistent).
pub fn detect_multi_clauding(sessions: &[SessionMeta]) -> MultiClauding {
    const OVERLAP_WINDOW_MS: i64 = 30 * 60000;
    let mut all_session_messages: Vec<(i64, &str)> = Vec::new();

    for session in sessions {
        for timestamp in &session.user_message_timestamps {
            let ts = parse_time(timestamp);
            if !ts.is_nan() {
                all_session_messages.push((ts as i64, session.session_id.as_str()));
            }
        }
    }

    all_session_messages.sort_by_key(|(ts, _)| *ts);

    let mut multi_claude_session_pairs: IndexSet<String> = IndexSet::new();
    let mut messages_during_multiclaude: IndexSet<String> = IndexSet::new();

    // Sliding window: session_last_index tracks the most recent index for
    // each session.
    let mut window_start = 0;
    let mut session_last_index: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();

    for i in 0..all_session_messages.len() {
        let (msg_ts, msg_session_id) = all_session_messages[i];

        // Shrink window from the left
        while window_start < i && msg_ts - all_session_messages[window_start].0 > OVERLAP_WINDOW_MS
        {
            let (_, expiring_session_id) = all_session_messages[window_start];
            if session_last_index.get(expiring_session_id) == Some(&window_start) {
                session_last_index.remove(expiring_session_id);
            }
            window_start += 1;
        }

        // Check if this session appeared earlier in the window (pattern:
        // s1 -> s2 -> s1)
        if let Some(&prev_index) = session_last_index.get(msg_session_id) {
            for j in prev_index + 1..i {
                let (between_ts, between_session_id) = all_session_messages[j];
                if between_session_id != msg_session_id {
                    let mut pair = [msg_session_id, between_session_id];
                    pair.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                    multi_claude_session_pairs.insert(pair.join(":"));
                    messages_during_multiclaude.insert(format!(
                        "{}:{msg_session_id}",
                        all_session_messages[prev_index].0
                    ));
                    messages_during_multiclaude
                        .insert(format!("{between_ts}:{between_session_id}"));
                    messages_during_multiclaude.insert(format!("{msg_ts}:{msg_session_id}"));
                    break;
                }
            }
        }

        session_last_index.insert(msg_session_id, i);
    }

    let mut sessions_with_overlaps: IndexSet<&str> = IndexSet::new();
    for pair in &multi_claude_session_pairs {
        let mut parts = pair.split(':');
        if let Some(s1) = parts.next().filter(|s1| !s1.is_empty()) {
            sessions_with_overlaps.insert(s1);
        }
        if let Some(s2) = parts.next().filter(|s2| !s2.is_empty()) {
            sessions_with_overlaps.insert(s2);
        }
    }

    MultiClauding {
        overlap_events: multi_claude_session_pairs.len() as f64,
        sessions_involved: sessions_with_overlaps.len() as f64,
        user_messages_during: messages_during_multiclaude.len() as f64,
    }
}

/// `(acc[key] || 0) + count` after a `count > 0` test: the test reads the
/// count as a number, and a number or a boolean adds. `@cometix offset:`
/// any other count is not added (module docs).
fn add_facet_count(map: &mut IndexMap<String, f64>, key: &str, count: &Value) {
    if js_to_number(count) > 0.0 && matches!(count, Value::Number(_) | Value::Bool(_)) {
        *map.entry(key.to_string()).or_insert(0.0) += js_to_number(count);
    }
}

/// Maps to: CC `:1145-1324` `aggregateData`.
fn aggregate_data(
    sessions: &[SessionMeta],
    facets: &IndexMap<String, SessionFacets>,
) -> AggregatedData {
    let mut result = AggregatedData {
        total_sessions: sessions.len() as f64,
        sessions_with_facets: facets.len() as f64,
        ..AggregatedData::default()
    };

    let mut dates: Vec<&str> = Vec::new();
    let mut all_response_times: Vec<f64> = Vec::new();
    let mut all_message_hours: Vec<Option<f64>> = Vec::new();

    for session in sessions {
        dates.push(&session.start_time);
        result.total_messages += session.user_message_count;
        result.total_duration_hours += session.duration_minutes / 60.0;
        result.total_input_tokens += session.input_tokens;
        result.total_output_tokens += session.output_tokens;
        result.git_commits += session.git_commits;
        result.git_pushes += session.git_pushes;

        // New stats aggregation
        result.total_interruptions += session.user_interruptions;
        result.total_tool_errors += session.tool_errors;
        for (cat, count) in ecmascript_object_entries(session.tool_error_categories.iter()) {
            *result
                .tool_error_categories
                .entry(cat.to_string())
                .or_insert(0.0) += count;
        }
        all_response_times.extend_from_slice(&session.user_response_times);
        if session.uses_task_agent {
            result.sessions_using_task_agent += 1.0;
        }
        if session.uses_mcp {
            result.sessions_using_mcp += 1.0;
        }
        if session.uses_web_search {
            result.sessions_using_web_search += 1.0;
        }
        if session.uses_web_fetch {
            result.sessions_using_web_fetch += 1.0;
        }

        // Additional stats aggregation
        result.total_lines_added += session.lines_added;
        result.total_lines_removed += session.lines_removed;
        result.total_files_modified += session.files_modified;
        all_message_hours.extend_from_slice(&session.message_hours);

        for (tool, count) in ecmascript_object_entries(session.tool_counts.iter()) {
            *result.tool_counts.entry(tool.to_string()).or_insert(0.0) += count;
        }

        for (lang, count) in ecmascript_object_entries(session.languages.iter()) {
            *result.languages.entry(lang.to_string()).or_insert(0.0) += count;
        }

        if !session.project_path.is_empty() {
            *result
                .projects
                .entry(session.project_path.clone())
                .or_insert(0.0) += 1.0;
        }

        let session_facets = facets.get(&session.session_id);
        if let Some(session_facets) = session_facets {
            // Goal categories
            for (cat, count) in safe_entries(session_facets.get("goal_categories")) {
                add_facet_count(&mut result.goal_categories, &cat, count);
            }

            // Outcomes
            *result
                .outcomes
                .entry(template_string(session_facets.get("outcome")))
                .or_insert(0.0) += 1.0;

            // Satisfaction counts
            for (level, count) in safe_entries(session_facets.get("user_satisfaction_counts")) {
                add_facet_count(&mut result.satisfaction, &level, count);
            }

            // Helpfulness
            *result
                .helpfulness
                .entry(template_string(session_facets.get("claude_helpfulness")))
                .or_insert(0.0) += 1.0;

            // Session types
            *result
                .session_types
                .entry(template_string(session_facets.get("session_type")))
                .or_insert(0.0) += 1.0;

            // Friction counts
            for (friction_type, count) in safe_entries(session_facets.get("friction_counts")) {
                add_facet_count(&mut result.friction, &friction_type, count);
            }

            // Success factors
            if session_facets.get("primary_success") != Some(&Value::String("none".to_string())) {
                *result
                    .success
                    .entry(template_string(session_facets.get("primary_success")))
                    .or_insert(0.0) += 1.0;
            }
        }

        if result.session_summaries.len() < 50 {
            result.session_summaries.push(SessionSummary {
                id: js_slice_to(&session.session_id, 8),
                date: session
                    .start_time
                    .split('T')
                    .next()
                    .unwrap_or_default()
                    .to_string(),
                summary: match session.summary.as_deref().truthy() {
                    Some(summary) => summary.to_string(),
                    None => js_slice_to(&session.first_prompt, 100),
                },
                goal: session_facets
                    .and_then(|facets| facets.get("underlying_goal"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
        }
    }

    dates.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let date_of = |date: Option<&&str>| {
        date.map(|date| date.split('T').next().unwrap_or_default().to_string())
            .unwrap_or_default()
    };
    result.date_range.start = date_of(dates.first());
    result.date_range.end = date_of(dates.last());

    // Calculate response time stats
    if !all_response_times.is_empty() {
        let mut sorted = all_response_times.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = sorted[sorted.len() / 2];
        result.median_response_time = if median == 0.0 || median.is_nan() {
            0.0
        } else {
            median
        };
        result.avg_response_time =
            all_response_times.iter().sum::<f64>() / all_response_times.len() as f64;
    }
    result.user_response_times = all_response_times;

    // Calculate days active and messages per day
    let unique_days = dates
        .iter()
        .map(|date| date.split('T').next().unwrap_or_default())
        .collect::<IndexSet<_>>();
    result.days_active = unique_days.len() as f64;
    result.messages_per_day = if result.days_active > 0.0 {
        math_round((result.total_messages / result.days_active) * 10.0) / 10.0
    } else {
        0.0
    };

    // Store message hours for time-of-day chart
    result.message_hours = all_message_hours;

    result.multi_clauding = detect_multi_clauding(sessions);

    result
}

// ============================================================================
// Parallel Insights Generation (6 sections)
// ============================================================================

/// Maps to: CC `:1329-1333` `InsightSection`.
struct InsightSection {
    name: &'static str,
    prompt: String,
    max_tokens: u32,
}

/// Maps to: CC `:1335-1495` `INSIGHT_SECTIONS`: the sections that run in
/// parallel first, the internal audience's two feedback sections among them.
fn insight_sections() -> Vec<InsightSection> {
    let section = |name, prompt: &str| InsightSection {
        name,
        prompt: prompt.to_string(),
        max_tokens: 8192,
    };
    let mut sections = vec![
        section(
            "project_areas",
            r#"Analyze this Claude Code usage data and identify project areas.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "areas": [
    {"name": "Area name", "session_count": N, "description": "2-3 sentences about what was worked on and how Claude Code was used."}
  ]
}

Include 4-5 areas. Skip internal CC operations."#,
        ),
        section(
            "interaction_style",
            r#"Analyze this Claude Code usage data and describe the user's interaction style.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "narrative": "2-3 paragraphs analyzing HOW the user interacts with Claude Code. Use second person 'you'. Describe patterns: iterate quickly vs detailed upfront specs? Interrupt often or let Claude run? Include specific examples. Use **bold** for key insights.",
  "key_pattern": "One sentence summary of most distinctive interaction style"
}"#,
        ),
        section(
            "what_works",
            r#"Analyze this Claude Code usage data and identify what's working well for this user. Use second person ("you").

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "intro": "1 sentence of context",
  "impressive_workflows": [
    {"title": "Short title (3-6 words)", "description": "2-3 sentences describing the impressive workflow or approach. Use 'you' not 'the user'."}
  ]
}

Include 3 impressive workflows."#,
        ),
        section(
            "friction_analysis",
            r#"Analyze this Claude Code usage data and identify friction points for this user. Use second person ("you").

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "intro": "1 sentence summarizing friction patterns",
  "categories": [
    {"category": "Concrete category name", "description": "1-2 sentences explaining this category and what could be done differently. Use 'you' not 'the user'.", "examples": ["Specific example with consequence", "Another example"]}
  ]
}

Include 3 friction categories with 2 examples each."#,
        ),
        section(
            "suggestions",
            r##"Analyze this Claude Code usage data and suggest improvements.

## CC FEATURES REFERENCE (pick from these for features_to_try):
1. **MCP Servers**: Connect Claude to external tools, databases, and APIs via Model Context Protocol.
   - How to use: Run `claude mcp add <server-name> -- <command>`
   - Good for: database queries, Slack integration, GitHub issue lookup, connecting to internal APIs

2. **Custom Skills**: Reusable prompts you define as markdown files that run with a single /command.
   - How to use: Create `.claude/skills/commit/SKILL.md` with instructions. Then type `/commit` to run it.
   - Good for: repetitive workflows - /commit, /review, /test, /deploy, /pr, or complex multi-step workflows

3. **Hooks**: Shell commands that auto-run at specific lifecycle events.
   - How to use: Add to `.claude/settings.json` under "hooks" key.
   - Good for: auto-formatting code, running type checks, enforcing conventions

4. **Headless Mode**: Run Claude non-interactively from scripts and CI/CD.
   - How to use: `claude -p "fix lint errors" --allowedTools "Edit,Read,Bash"`
   - Good for: CI/CD integration, batch code fixes, automated reviews

5. **Task Agents**: Claude spawns focused sub-agents for complex exploration or parallel work.
   - How to use: Claude auto-invokes when helpful, or ask "use an agent to explore X"
   - Good for: codebase exploration, understanding complex systems

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "claude_md_additions": [
    {"addition": "A specific line or block to add to CLAUDE.md based on workflow patterns. E.g., 'Always run tests after modifying auth-related files'", "why": "1 sentence explaining why this would help based on actual sessions", "prompt_scaffold": "Instructions for where to add this in CLAUDE.md. E.g., 'Add under ## Testing section'"}
  ],
  "features_to_try": [
    {"feature": "Feature name from CC FEATURES REFERENCE above", "one_liner": "What it does", "why_for_you": "Why this would help YOU based on your sessions", "example_code": "Actual command or config to copy"}
  ],
  "usage_patterns": [
    {"title": "Short title", "suggestion": "1-2 sentence summary", "detail": "3-4 sentences explaining how this applies to YOUR work", "copyable_prompt": "A specific prompt to copy and try"}
  ]
}

IMPORTANT for claude_md_additions: PRIORITIZE instructions that appear MULTIPLE TIMES in the user data. If user told Claude the same thing in 2+ sessions (e.g., 'always run tests', 'use TypeScript'), that's a PRIME candidate - they shouldn't have to repeat themselves.

IMPORTANT for features_to_try: Pick 2-3 from the CC FEATURES REFERENCE above. Include 2-3 items for each category."##,
        ),
        section(
            "on_the_horizon",
            r#"Analyze this Claude Code usage data and identify future opportunities.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "intro": "1 sentence about evolving AI-assisted development",
  "opportunities": [
    {"title": "Short title (4-8 words)", "whats_possible": "2-3 ambitious sentences about autonomous workflows", "how_to_try": "1-2 sentences mentioning relevant tooling", "copyable_prompt": "Detailed prompt to try"}
  ]
}

Include 3 opportunities. Think BIG - autonomous workflows, parallel agents, iterating against tests."#,
        ),
    ];
    if has_internal_capability(InternalCapability::Commands) {
        sections.push(section(
            "cc_team_improvements",
            r#"Analyze this Claude Code usage data and suggest product improvements for the CC team.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "improvements": [
    {"title": "Product/tooling improvement", "detail": "3-4 sentences describing the improvement", "evidence": "3-4 sentences with specific session examples"}
  ]
}

Include 2-3 improvements based on friction patterns observed."#,
        ));
        sections.push(section(
            "model_behavior_improvements",
            r#"Analyze this Claude Code usage data and suggest model behavior improvements.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "improvements": [
    {"title": "Model behavior change", "detail": "3-4 sentences describing what the model should do differently", "evidence": "3-4 sentences with specific examples"}
  ]
}

Include 2-3 improvements based on friction patterns observed."#,
        ));
    }
    sections.push(section(
        "fun_ending",
        r#"Analyze this Claude Code usage data and find a memorable moment.

RESPOND WITH ONLY A VALID JSON OBJECT:
{
  "headline": "A memorable QUALITATIVE moment from the transcripts - not a statistic. Something human, funny, or surprising.",
  "detail": "Brief context about when/where this happened"
}

Find something genuinely interesting or amusing from the session summaries."#,
    ));
    sections
}

/// Maps to: CC `:1497-1570` `InsightResults`: each section's JSON object
/// under its name.
pub type InsightResults = serde_json::Map<String, Value>;

/// Maps to: CC `:1572-1610` `generateSectionInsight`: the section's JSON
/// object, or `None` for a reply without one, one that does not parse, or a
/// request that fails (logged).
async fn generate_section_insight(
    section: &InsightSection,
    data_context: &str,
) -> (&'static str, Option<Value>) {
    let reply = crate::services::api::claude::query_with_model(
        &Vec::new(),
        &format!("{}\n\nDATA:\n{data_context}", section.prompt),
        None,
        &query_options(get_insights_model(), section.max_tokens),
    )
    .await;
    let text = match query_reply_text(reply) {
        Ok(text) => text,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
                "{} failed: {}",
                section.name,
                crate::utils::errors::js_error_name_and_message(&error).1
            )));
            return (section.name, None);
        }
    };

    if !text.is_empty() {
        // Parse JSON from response
        if let Some(json_match) = JSON_OBJECT_PATTERN.find(&text) {
            return (
                section.name,
                crate::utils::slow_operations::json_parse(&text[json_match.range()])
                    .ok()
                    .map(|parsed| parsed.to_json()),
            );
        }
    }
    (section.name, None)
}

/// `(insights.section as {…})?.field?.map(item => …).join('\n') || ''` over
/// a generated section: one line per item, from `line`.
fn section_lines(
    insights: &InsightResults,
    section: &str,
    field: &str,
    line: impl Fn(&Value) -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let items = js_map_items(
        insights.get(section).and_then(|section| section.get(field)),
        &format!("insights.{section}?.{field}?.map"),
    )?;
    Ok(match items {
        Some(items) => items
            .iter()
            .map(line)
            .collect::<anyhow::Result<Vec<_>>>()?
            .join("\n"),
        None => String::new(),
    })
}

/// Maps to: CC `:1612-1799` `generateParallelInsights`: the sections run in
/// parallel on the aggregated data and the facets, then "At a Glance" on
/// what they wrote.
async fn generate_parallel_insights(
    data: &AggregatedData,
    facets: &IndexMap<String, SessionFacets>,
) -> anyhow::Result<InsightResults> {
    // Build data context string
    let facet_summaries = facets
        .values()
        .take(50)
        .map(|f| {
            format!(
                "- {} ({}, {})",
                template_string(f.get("brief_summary")),
                template_string(f.get("outcome")),
                template_string(f.get("claude_helpfulness"))
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let friction_details = facets
        .values()
        .filter(|f| f.get("friction_detail").is_some_and(js_to_boolean))
        .take(20)
        .map(|f| format!("- {}", template_string(f.get("friction_detail"))))
        .collect::<Vec<_>>()
        .join("\n");

    let user_instructions = facets
        .values()
        .flat_map(|f| {
            match f
                .get("user_instructions_to_claude")
                .filter(|value| js_to_boolean(value))
            {
                Some(Value::Array(items)) => items.iter().collect::<Vec<_>>(),
                Some(value) => vec![value],
                None => Vec::new(),
            }
        })
        .take(15)
        .map(|i| format!("- {}", js_string(i)))
        .collect::<Vec<_>>()
        .join("\n");

    let top_entries = |map: &IndexMap<String, f64>| {
        let mut entries = ecmascript_object_entries(map.iter());
        entries.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
        Value::Array(
            entries
                .into_iter()
                .take(8)
                .map(|(key, count)| json!([key, count]))
                .collect(),
        )
    };
    let object = |map: &IndexMap<String, f64>| {
        Value::Object(
            map.iter()
                .map(|(key, count)| (key.clone(), json!(count)))
                .collect(),
        )
    };
    let data_context = crate::utils::slow_operations::json_stringify(
        &json!({
            "sessions": data.total_sessions,
            "analyzed": data.sessions_with_facets,
            "date_range": {"start": data.date_range.start, "end": data.date_range.end},
            "messages": data.total_messages,
            "hours": math_round(data.total_duration_hours),
            "commits": data.git_commits,
            "top_tools": top_entries(&data.tool_counts),
            "top_goals": top_entries(&data.goal_categories),
            "outcomes": object(&data.outcomes),
            "satisfaction": object(&data.satisfaction),
            "friction": object(&data.friction),
            "success": object(&data.success),
            "languages": object(&data.languages),
        }),
        2,
    );

    let full_context = format!(
        "{data_context}\n\nSESSION SUMMARIES:\n{facet_summaries}\n\nFRICTION DETAILS:\n{friction_details}\n\nUSER INSTRUCTIONS TO CLAUDE:\n{}",
        if user_instructions.is_empty() {
            "None captured"
        } else {
            &user_instructions
        }
    );

    // Run sections in parallel first (excluding at_a_glance)
    let sections = insight_sections();
    let results = futures::future::join_all(
        sections
            .iter()
            .map(|section| generate_section_insight(section, &full_context)),
    )
    .await;

    // Combine results
    let mut insights = InsightResults::new();
    for (name, result) in results {
        if let Some(result) = result.filter(js_to_boolean) {
            insights.insert(name.to_string(), result);
        }
    }

    // Build rich context from generated sections for At a Glance
    let named_line = |first: &'static str, second: &'static str| {
        move |item: &Value| -> anyhow::Result<String> {
            Ok(format!(
                "- {}: {}",
                template_string(js_get(item, first)?),
                template_string(js_get(item, second)?)
            ))
        }
    };
    let project_areas_text = section_lines(
        &insights,
        "project_areas",
        "areas",
        named_line("name", "description"),
    )?;
    let big_wins_text = section_lines(
        &insights,
        "what_works",
        "impressive_workflows",
        named_line("title", "description"),
    )?;
    let friction_text = section_lines(
        &insights,
        "friction_analysis",
        "categories",
        named_line("category", "description"),
    )?;
    let features_text = section_lines(
        &insights,
        "suggestions",
        "features_to_try",
        named_line("feature", "one_liner"),
    )?;
    let patterns_text = section_lines(
        &insights,
        "suggestions",
        "usage_patterns",
        named_line("title", "suggestion"),
    )?;
    let horizon_text = section_lines(
        &insights,
        "on_the_horizon",
        "opportunities",
        named_line("title", "whats_possible"),
    )?;

    // Now generate "At a Glance" with access to other sections' outputs
    let at_a_glance_prompt = format!(
        r#"You're writing an "At a Glance" summary for a Claude Code usage insights report for Claude Code users. The goal is to help them understand their usage and improve how they can use Claude better, especially as models improve.

Use this 4-part structure:

1. **What's working** - What is the user's unique style of interacting with Claude and what are some impactful things they've done? You can include one or two details, but keep it high level since things might not be fresh in the user's memory. Don't be fluffy or overly complimentary. Also, don't focus on the tool calls they use.

2. **What's hindering you** - Split into (a) Claude's fault (misunderstandings, wrong approaches, bugs) and (b) user-side friction (not providing enough context, environment issues -- ideally more general than just one project). Be honest but constructive.

3. **Quick wins to try** - Specific Claude Code features they could try from the examples below, or a workflow technique if you think it's really compelling. (Avoid stuff like "Ask Claude to confirm before taking actions" or "Type out more context up front" which are less compelling.)

4. **Ambitious workflows for better models** - As we move to much more capable models over the next 3-6 months, what should they prepare for? What workflows that seem impossible now will become possible? Draw from the appropriate section below.

Keep each section to 2-3 not-too-long sentences. Don't overwhelm the user. Don't mention specific numerical stats or underlined_categories from the session data below. Use a coaching tone.

RESPOND WITH ONLY A VALID JSON OBJECT:
{{
  "whats_working": "(refer to instructions above)",
  "whats_hindering": "(refer to instructions above)",
  "quick_wins": "(refer to instructions above)",
  "ambitious_workflows": "(refer to instructions above)"
}}

SESSION DATA:
{full_context}

## Project Areas (what user works on)
{project_areas_text}

## Big Wins (impressive accomplishments)
{big_wins_text}

## Friction Categories (where things go wrong)
{friction_text}

## Features to Try
{features_text}

## Usage Patterns to Adopt
{patterns_text}

## On the Horizon (ambitious workflows for better models)
{horizon_text}"#
    );

    let at_a_glance_section = InsightSection {
        name: "at_a_glance",
        prompt: at_a_glance_prompt,
        max_tokens: 8192,
    };

    let (_, at_a_glance_result) = generate_section_insight(&at_a_glance_section, "").await;
    if let Some(result) = at_a_glance_result.filter(js_to_boolean) {
        insights.insert("at_a_glance".to_string(), result);
    }

    Ok(insights)
}

// ============================================================================
// HTML Report
// ============================================================================

/// `**(.+?)**`, the bold markers `escapeHtmlWithBold` and `markdownToHtml`
/// render.
static BOLD_PATTERN: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"\*\*(.+?)\*\*").expect("valid bold pattern"));

/// Maps to: CC `:1800-1804` `escapeHtmlWithBold`: escape HTML but render
/// `**bold**` as `<strong>`.
fn escape_html_with_bold(text: Option<&Value>) -> anyhow::Result<String> {
    let escaped = escape_html(text)?;
    Ok(crate::utils::string_utils::js_regex_replace_all(
        &escaped,
        &BOLD_PATTERN,
        "<strong>$1</strong>",
    ))
}

// Fixed orderings for specific charts (matching Python reference)
/// Maps to: CC `:1807-1814` `SATISFACTION_ORDER`.
const SATISFACTION_ORDER: &[&str] = &[
    "frustrated",
    "dissatisfied",
    "likely_satisfied",
    "satisfied",
    "happy",
    "unsure",
];

/// Maps to: CC `:1816-1822` `OUTCOME_ORDER`.
const OUTCOME_ORDER: &[&str] = &[
    "not_achieved",
    "partially_achieved",
    "mostly_achieved",
    "fully_achieved",
    "unclear_from_transcript",
];

/// `\b\w`, the first letter of each word a label is title-cased at.
static WORD_START_PATTERN: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"\b\w").expect("valid word start pattern"));

/// `Math.max(...values)`: `-Infinity` for none, `NaN` if any is.
fn math_max(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(f64::NEG_INFINITY, |max, value| {
        if max.is_nan() || value.is_nan() {
            f64::NAN
        } else {
            max.max(value)
        }
    })
}

/// Maps to: CC `:1824-1861` `generateBarChart`: the items in `fixed_order`
/// that have a count, or the `max_items` highest counts.
fn generate_bar_chart(
    data: &IndexMap<String, f64>,
    color: &str,
    max_items: usize,
    fixed_order: Option<&[&str]>,
) -> String {
    let entries: Vec<(&str, f64)> = match fixed_order {
        // Use fixed order, only including items that exist in data
        Some(fixed_order) => fixed_order
            .iter()
            .filter_map(|key| data.get(*key).map(|count| (*key, *count)))
            .filter(|(_, count)| *count > 0.0)
            .collect(),
        // Sort by count descending
        None => {
            let mut entries = ecmascript_object_entries(data.iter())
                .into_iter()
                .map(|(key, count)| (key, *count))
                .collect::<Vec<_>>();
            entries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            entries.truncate(max_items);
            entries
        }
    };

    if entries.is_empty() {
        return "<p class=\"empty\">No data</p>".to_string();
    }

    let max_val = math_max(entries.iter().map(|(_, count)| *count));
    entries
        .iter()
        .map(|(label, count)| {
            let pct = (count / max_val) * 100.0;
            // Use LABEL_MAP if available, otherwise clean up underscores and
            // title case. `@cometix offset:` an `Object.prototype` name is
            // not found in it (module docs).
            let clean_label = match LABEL_MAP.iter().find(|(key, _)| key == label) {
                Some((_, clean)) => clean.to_string(),
                None => {
                    let spaced = label.replace('_', " ");
                    let units = spaced.encode_utf16().collect::<Vec<_>>();
                    String::from_utf16_lossy(&crate::utils::string_utils::js_regex_replace_all_with(
                        &units,
                        &WORD_START_PATTERN,
                        |matched| {
                            String::from_utf16_lossy(&units[matched.range()])
                                .to_uppercase()
                                .encode_utf16()
                                .collect()
                        },
                    ))
                }
            };
            format!(
                r#"<div class="bar-row">
        <div class="bar-label">{}</div>
        <div class="bar-track"><div class="bar-fill" style="width:{}%;background:{color}"></div></div>
        <div class="bar-value">{}</div>
      </div>"#,
                crate::utils::xml::escape_xml_attr(&clean_label),
                javascript_number_to_string(pct),
                javascript_number_to_string(*count)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps to: CC `:1863-1900` `generateResponseTimeHistogram`.
fn generate_response_time_histogram(times: &[f64]) -> String {
    if times.is_empty() {
        return "<p class=\"empty\">No response time data</p>".to_string();
    }

    // Create buckets (matching Python reference)
    let mut buckets: IndexMap<&str, f64> =
        ["2-10s", "10-30s", "30s-1m", "1-2m", "2-5m", "5-15m", ">15m"]
            .into_iter()
            .map(|label| (label, 0.0))
            .collect();

    for &t in times {
        let bucket = if t < 10.0 {
            "2-10s"
        } else if t < 30.0 {
            "10-30s"
        } else if t < 60.0 {
            "30s-1m"
        } else if t < 120.0 {
            "1-2m"
        } else if t < 300.0 {
            "2-5m"
        } else if t < 900.0 {
            "5-15m"
        } else {
            ">15m"
        };
        buckets[bucket] += 1.0;
    }

    let max_val = math_max(buckets.values().copied());
    if max_val == 0.0 {
        return "<p class=\"empty\">No response time data</p>".to_string();
    }

    buckets
        .iter()
        .map(|(label, count)| {
            let pct = (count / max_val) * 100.0;
            format!(
                r##"<div class="bar-row">
        <div class="bar-label">{label}</div>
        <div class="bar-track"><div class="bar-fill" style="width:{}%;background:#6366f1"></div></div>
        <div class="bar-value">{}</div>
      </div>"##,
                javascript_number_to_string(pct),
                javascript_number_to_string(*count)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The property key an hour is counted under (`hourCounts[h]`): the
/// number's text, `NaN` included, or `null` for a hour a cached file holds
/// as `null`.
fn hour_key(hour: Option<f64>) -> String {
    hour.map_or_else(|| "null".to_string(), javascript_number_to_string)
}

/// Maps to: CC `:1902-1937` `generateTimeOfDayChart`.
fn generate_time_of_day_chart(message_hours: &[Option<f64>]) -> String {
    if message_hours.is_empty() {
        return "<p class=\"empty\">No time data</p>".to_string();
    }

    // Group into time periods
    let periods: [(&str, std::ops::Range<u32>); 4] = [
        ("Morning (6-12)", 6..12),
        ("Afternoon (12-18)", 12..18),
        ("Evening (18-24)", 18..24),
        ("Night (0-6)", 0..6),
    ];

    let mut hour_counts: IndexMap<String, f64> = IndexMap::new();
    for &h in message_hours {
        *hour_counts.entry(hour_key(h)).or_insert(0.0) += 1.0;
    }

    let period_counts = periods
        .iter()
        .map(|(label, range)| {
            (
                *label,
                range
                    .clone()
                    .map(|h| hour_counts.get(&h.to_string()).copied().unwrap_or(0.0))
                    .sum::<f64>(),
            )
        })
        .collect::<Vec<_>>();

    let max_val = math_max(period_counts.iter().map(|(_, count)| *count));
    let max_val = if max_val == 0.0 || max_val.is_nan() {
        1.0
    } else {
        max_val
    };

    let bars_html = period_counts
        .iter()
        .map(|(label, count)| {
            format!(
                r##"
      <div class="bar-row">
        <div class="bar-label">{label}</div>
        <div class="bar-track"><div class="bar-fill" style="width:{}%;background:#8b5cf6"></div></div>
        <div class="bar-value">{}</div>
      </div>"##,
                javascript_number_to_string((count / max_val) * 100.0),
                javascript_number_to_string(*count)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    format!(r#"<div id="hour-histogram">{bars_html}</div>"#)
}

/// Maps to: CC `:1939-1945` `getHourCountsJson`.
fn get_hour_counts_json(message_hours: &[Option<f64>]) -> String {
    let mut hour_counts = serde_json::Map::new();
    for &h in message_hours {
        let key = hour_key(h);
        let count = hour_counts.get(&key).and_then(Value::as_f64).unwrap_or(0.0);
        hour_counts.insert(key, json!(count + 1.0));
    }
    crate::utils::slow_operations::json_stringify(&Value::Object(hour_counts), 0)
}

/// Maps to: CC `generateHtmlReport`'s `markdownToHtml` (`:1951-1964`): each
/// paragraph escaped, with bold, bullets and line breaks.
fn markdown_to_html(md: &Value) -> anyhow::Result<String> {
    static BULLET_PATTERN: LazyLock<regress::Regex> =
        LazyLock::new(|| regress::Regex::with_flags(r"^- ", "m").expect("valid bullet pattern"));
    static NEWLINE_PATTERN: LazyLock<regress::Regex> =
        LazyLock::new(|| regress::Regex::new(r"\n").expect("valid newline pattern"));
    if !js_to_boolean(md) {
        return Ok(String::new());
    }
    let Value::String(md) = md else {
        return Err(JsTypeError::new("md.split is not a function".to_string()).into());
    };
    Ok(md
        .split("\n\n")
        .map(|p| {
            let html = crate::utils::xml::escape_xml_attr(p);
            let html = crate::utils::string_utils::js_regex_replace_all(
                &html,
                &BOLD_PATTERN,
                "<strong>$1</strong>",
            );
            let html =
                crate::utils::string_utils::js_regex_replace_all(&html, &BULLET_PATTERN, "• ");
            let html =
                crate::utils::string_utils::js_regex_replace_all(&html, &NEWLINE_PATTERN, "<br>");
            format!("<p>{html}</p>")
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Maps to: CC `generateHtmlReport`'s `css` (`:2272-2382`).
const REPORT_CSS: &str = r##"
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body { font-family: 'Inter', -apple-system, BlinkMacSystemFont, sans-serif; background: #f8fafc; color: #334155; line-height: 1.65; padding: 48px 24px; }
    .container { max-width: 800px; margin: 0 auto; }
    h1 { font-size: 32px; font-weight: 700; color: #0f172a; margin-bottom: 8px; }
    h2 { font-size: 20px; font-weight: 600; color: #0f172a; margin-top: 48px; margin-bottom: 16px; }
    .subtitle { color: #64748b; font-size: 15px; margin-bottom: 32px; }
    .nav-toc { display: flex; flex-wrap: wrap; gap: 8px; margin: 24px 0 32px 0; padding: 16px; background: white; border-radius: 8px; border: 1px solid #e2e8f0; }
    .nav-toc a { font-size: 12px; color: #64748b; text-decoration: none; padding: 6px 12px; border-radius: 6px; background: #f1f5f9; transition: all 0.15s; }
    .nav-toc a:hover { background: #e2e8f0; color: #334155; }
    .stats-row { display: flex; gap: 24px; margin-bottom: 40px; padding: 20px 0; border-top: 1px solid #e2e8f0; border-bottom: 1px solid #e2e8f0; flex-wrap: wrap; }
    .stat { text-align: center; }
    .stat-value { font-size: 24px; font-weight: 700; color: #0f172a; }
    .stat-label { font-size: 11px; color: #64748b; text-transform: uppercase; }
    .at-a-glance { background: linear-gradient(135deg, #fef3c7 0%, #fde68a 100%); border: 1px solid #f59e0b; border-radius: 12px; padding: 20px 24px; margin-bottom: 32px; }
    .glance-title { font-size: 16px; font-weight: 700; color: #92400e; margin-bottom: 16px; }
    .glance-sections { display: flex; flex-direction: column; gap: 12px; }
    .glance-section { font-size: 14px; color: #78350f; line-height: 1.6; }
    .glance-section strong { color: #92400e; }
    .see-more { color: #b45309; text-decoration: none; font-size: 13px; white-space: nowrap; }
    .see-more:hover { text-decoration: underline; }
    .project-areas { display: flex; flex-direction: column; gap: 12px; margin-bottom: 32px; }
    .project-area { background: white; border: 1px solid #e2e8f0; border-radius: 8px; padding: 16px; }
    .area-header { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; }
    .area-name { font-weight: 600; font-size: 15px; color: #0f172a; }
    .area-count { font-size: 12px; color: #64748b; background: #f1f5f9; padding: 2px 8px; border-radius: 4px; }
    .area-desc { font-size: 14px; color: #475569; line-height: 1.5; }
    .narrative { background: white; border: 1px solid #e2e8f0; border-radius: 8px; padding: 20px; margin-bottom: 24px; }
    .narrative p { margin-bottom: 12px; font-size: 14px; color: #475569; line-height: 1.7; }
    .key-insight { background: #f0fdf4; border: 1px solid #bbf7d0; border-radius: 8px; padding: 12px 16px; margin-top: 12px; font-size: 14px; color: #166534; }
    .section-intro { font-size: 14px; color: #64748b; margin-bottom: 16px; }
    .big-wins { display: flex; flex-direction: column; gap: 12px; margin-bottom: 24px; }
    .big-win { background: #f0fdf4; border: 1px solid #bbf7d0; border-radius: 8px; padding: 16px; }
    .big-win-title { font-weight: 600; font-size: 15px; color: #166534; margin-bottom: 8px; }
    .big-win-desc { font-size: 14px; color: #15803d; line-height: 1.5; }
    .friction-categories { display: flex; flex-direction: column; gap: 16px; margin-bottom: 24px; }
    .friction-category { background: #fef2f2; border: 1px solid #fca5a5; border-radius: 8px; padding: 16px; }
    .friction-title { font-weight: 600; font-size: 15px; color: #991b1b; margin-bottom: 6px; }
    .friction-desc { font-size: 13px; color: #7f1d1d; margin-bottom: 10px; }
    .friction-examples { margin: 0 0 0 20px; font-size: 13px; color: #334155; }
    .friction-examples li { margin-bottom: 4px; }
    .claude-md-section { background: #eff6ff; border: 1px solid #bfdbfe; border-radius: 8px; padding: 16px; margin-bottom: 20px; }
    .claude-md-section h3 { font-size: 14px; font-weight: 600; color: #1e40af; margin: 0 0 12px 0; }
    .claude-md-actions { margin-bottom: 12px; padding-bottom: 12px; border-bottom: 1px solid #dbeafe; }
    .copy-all-btn { background: #2563eb; color: white; border: none; border-radius: 4px; padding: 6px 12px; font-size: 12px; cursor: pointer; font-weight: 500; transition: all 0.2s; }
    .copy-all-btn:hover { background: #1d4ed8; }
    .copy-all-btn.copied { background: #16a34a; }
    .claude-md-item { display: flex; flex-wrap: wrap; align-items: flex-start; gap: 8px; padding: 10px 0; border-bottom: 1px solid #dbeafe; }
    .claude-md-item:last-child { border-bottom: none; }
    .cmd-checkbox { margin-top: 2px; }
    .cmd-code { background: white; padding: 8px 12px; border-radius: 4px; font-size: 12px; color: #1e40af; border: 1px solid #bfdbfe; font-family: monospace; display: block; white-space: pre-wrap; word-break: break-word; flex: 1; }
    .cmd-why { font-size: 12px; color: #64748b; width: 100%; padding-left: 24px; margin-top: 4px; }
    .features-section, .patterns-section { display: flex; flex-direction: column; gap: 12px; margin: 16px 0; }
    .feature-card { background: #f0fdf4; border: 1px solid #86efac; border-radius: 8px; padding: 16px; }
    .pattern-card { background: #f0f9ff; border: 1px solid #7dd3fc; border-radius: 8px; padding: 16px; }
    .feature-title, .pattern-title { font-weight: 600; font-size: 15px; color: #0f172a; margin-bottom: 6px; }
    .feature-oneliner { font-size: 14px; color: #475569; margin-bottom: 8px; }
    .pattern-summary { font-size: 14px; color: #475569; margin-bottom: 8px; }
    .feature-why, .pattern-detail { font-size: 13px; color: #334155; line-height: 1.5; }
    .feature-examples { margin-top: 12px; }
    .feature-example { padding: 8px 0; border-top: 1px solid #d1fae5; }
    .feature-example:first-child { border-top: none; }
    .example-desc { font-size: 13px; color: #334155; margin-bottom: 6px; }
    .example-code-row { display: flex; align-items: flex-start; gap: 8px; }
    .example-code { flex: 1; background: #f1f5f9; padding: 8px 12px; border-radius: 4px; font-family: monospace; font-size: 12px; color: #334155; overflow-x: auto; white-space: pre-wrap; }
    .copyable-prompt-section { margin-top: 12px; padding-top: 12px; border-top: 1px solid #e2e8f0; }
    .copyable-prompt-row { display: flex; align-items: flex-start; gap: 8px; }
    .copyable-prompt { flex: 1; background: #f8fafc; padding: 10px 12px; border-radius: 4px; font-family: monospace; font-size: 12px; color: #334155; border: 1px solid #e2e8f0; white-space: pre-wrap; line-height: 1.5; }
    .feature-code { background: #f8fafc; padding: 12px; border-radius: 6px; margin-top: 12px; border: 1px solid #e2e8f0; display: flex; align-items: flex-start; gap: 8px; }
    .feature-code code { flex: 1; font-family: monospace; font-size: 12px; color: #334155; white-space: pre-wrap; }
    .pattern-prompt { background: #f8fafc; padding: 12px; border-radius: 6px; margin-top: 12px; border: 1px solid #e2e8f0; }
    .pattern-prompt code { font-family: monospace; font-size: 12px; color: #334155; display: block; white-space: pre-wrap; margin-bottom: 8px; }
    .prompt-label { font-size: 11px; font-weight: 600; text-transform: uppercase; color: #64748b; margin-bottom: 6px; }
    .copy-btn { background: #e2e8f0; border: none; border-radius: 4px; padding: 4px 8px; font-size: 11px; cursor: pointer; color: #475569; flex-shrink: 0; }
    .copy-btn:hover { background: #cbd5e1; }
    .charts-row { display: grid; grid-template-columns: 1fr 1fr; gap: 24px; margin: 24px 0; }
    .chart-card { background: white; border: 1px solid #e2e8f0; border-radius: 8px; padding: 16px; }
    .chart-title { font-size: 12px; font-weight: 600; color: #64748b; text-transform: uppercase; margin-bottom: 12px; }
    .bar-row { display: flex; align-items: center; margin-bottom: 6px; }
    .bar-label { width: 100px; font-size: 11px; color: #475569; flex-shrink: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .bar-track { flex: 1; height: 6px; background: #f1f5f9; border-radius: 3px; margin: 0 8px; }
    .bar-fill { height: 100%; border-radius: 3px; }
    .bar-value { width: 28px; font-size: 11px; font-weight: 500; color: #64748b; text-align: right; }
    .empty { color: #94a3b8; font-size: 13px; }
    .horizon-section { display: flex; flex-direction: column; gap: 16px; }
    .horizon-card { background: linear-gradient(135deg, #faf5ff 0%, #f5f3ff 100%); border: 1px solid #c4b5fd; border-radius: 8px; padding: 16px; }
    .horizon-title { font-weight: 600; font-size: 15px; color: #5b21b6; margin-bottom: 8px; }
    .horizon-possible { font-size: 14px; color: #334155; margin-bottom: 10px; line-height: 1.5; }
    .horizon-tip { font-size: 13px; color: #6b21a8; background: rgba(255,255,255,0.6); padding: 8px 12px; border-radius: 4px; }
    .feedback-header { margin-top: 48px; color: #64748b; font-size: 16px; }
    .feedback-intro { font-size: 13px; color: #94a3b8; margin-bottom: 16px; }
    .feedback-section { margin-top: 16px; }
    .feedback-section h3 { font-size: 14px; font-weight: 600; color: #475569; margin-bottom: 12px; }
    .feedback-card { background: white; border: 1px solid #e2e8f0; border-radius: 8px; padding: 16px; margin-bottom: 12px; }
    .feedback-card.team-card { background: #eff6ff; border-color: #bfdbfe; }
    .feedback-card.model-card { background: #faf5ff; border-color: #e9d5ff; }
    .feedback-title { font-weight: 600; font-size: 14px; color: #0f172a; margin-bottom: 6px; }
    .feedback-detail { font-size: 13px; color: #475569; line-height: 1.5; }
    .feedback-evidence { font-size: 12px; color: #64748b; margin-top: 8px; }
    .fun-ending { background: linear-gradient(135deg, #fef3c7 0%, #fde68a 100%); border: 1px solid #fbbf24; border-radius: 12px; padding: 24px; margin-top: 40px; text-align: center; }
    .fun-headline { font-size: 18px; font-weight: 600; color: #78350f; margin-bottom: 8px; }
    .fun-detail { font-size: 14px; color: #92400e; }
    .collapsible-section { margin-top: 16px; }
    .collapsible-header { display: flex; align-items: center; gap: 8px; cursor: pointer; padding: 12px 0; border-bottom: 1px solid #e2e8f0; }
    .collapsible-header h3 { margin: 0; font-size: 14px; font-weight: 600; color: #475569; }
    .collapsible-arrow { font-size: 12px; color: #94a3b8; transition: transform 0.2s; }
    .collapsible-content { display: none; padding-top: 16px; }
    .collapsible-content.open { display: block; }
    .collapsible-header.open .collapsible-arrow { transform: rotate(90deg); }
    @media (max-width: 640px) { .charts-row { grid-template-columns: 1fr; } .stats-row { justify-content: center; } }
  "##;

/// Maps to: CC `generateHtmlReport`'s `js` (`:2386-2482`), split at its one
/// interpolation, the hour counts.
const REPORT_JS_BEFORE_HOUR_COUNTS: &str = r##"
    function toggleCollapsible(header) {
      header.classList.toggle('open');
      const content = header.nextElementSibling;
      content.classList.toggle('open');
    }
    function copyText(btn) {
      const code = btn.previousElementSibling;
      navigator.clipboard.writeText(code.textContent).then(() => {
        btn.textContent = 'Copied!';
        setTimeout(() => { btn.textContent = 'Copy'; }, 2000);
      });
    }
    function copyCmdItem(idx) {
      const checkbox = document.getElementById('cmd-' + idx);
      if (checkbox) {
        const text = checkbox.dataset.text;
        navigator.clipboard.writeText(text).then(() => {
          const btn = checkbox.nextElementSibling.querySelector('.copy-btn');
          if (btn) { btn.textContent = 'Copied!'; setTimeout(() => { btn.textContent = 'Copy'; }, 2000); }
        });
      }
    }
    function copyAllCheckedClaudeMd() {
      const checkboxes = document.querySelectorAll('.cmd-checkbox:checked');
      const texts = [];
      checkboxes.forEach(cb => {
        if (cb.dataset.text) { texts.push(cb.dataset.text); }
      });
      const combined = texts.join('\n');
      const btn = document.querySelector('.copy-all-btn');
      if (btn) {
        navigator.clipboard.writeText(combined).then(() => {
          btn.textContent = 'Copied ' + texts.length + ' items!';
          btn.classList.add('copied');
          setTimeout(() => { btn.textContent = 'Copy All Checked'; btn.classList.remove('copied'); }, 2000);
        });
      }
    }
    // Timezone selector for time of day chart (data is from our own analytics, not user input)
    const rawHourCounts = "##;

/// The rest of [`REPORT_JS_BEFORE_HOUR_COUNTS`]'s script.
const REPORT_JS_AFTER_HOUR_COUNTS: &str = r##";
    function updateHourHistogram(offsetFromPT) {
      const periods = [
        { label: "Morning (6-12)", range: [6,7,8,9,10,11] },
        { label: "Afternoon (12-18)", range: [12,13,14,15,16,17] },
        { label: "Evening (18-24)", range: [18,19,20,21,22,23] },
        { label: "Night (0-6)", range: [0,1,2,3,4,5] }
      ];
      const adjustedCounts = {};
      for (const [hour, count] of Object.entries(rawHourCounts)) {
        const newHour = (parseInt(hour) + offsetFromPT + 24) % 24;
        adjustedCounts[newHour] = (adjustedCounts[newHour] || 0) + count;
      }
      const periodCounts = periods.map(p => ({
        label: p.label,
        count: p.range.reduce((sum, h) => sum + (adjustedCounts[h] || 0), 0)
      }));
      const maxCount = Math.max(...periodCounts.map(p => p.count)) || 1;
      const container = document.getElementById('hour-histogram');
      container.textContent = '';
      periodCounts.forEach(p => {
        const row = document.createElement('div');
        row.className = 'bar-row';
        const label = document.createElement('div');
        label.className = 'bar-label';
        label.textContent = p.label;
        const track = document.createElement('div');
        track.className = 'bar-track';
        const fill = document.createElement('div');
        fill.className = 'bar-fill';
        fill.style.width = (p.count / maxCount) * 100 + '%';
        fill.style.background = '#8b5cf6';
        track.appendChild(fill);
        const value = document.createElement('div');
        value.className = 'bar-value';
        value.textContent = p.count;
        row.appendChild(label);
        row.appendChild(track);
        row.appendChild(value);
        container.appendChild(row);
      });
    }
    document.getElementById('timezone-select').addEventListener('change', function() {
      const customInput = document.getElementById('custom-offset');
      if (this.value === 'custom') {
        customInput.style.display = 'inline-block';
        customInput.focus();
      } else {
        customInput.style.display = 'none';
        updateHourHistogram(parseInt(this.value));
      }
    });
    document.getElementById('custom-offset').addEventListener('change', function() {
      const offset = parseInt(this.value) + 8;
      updateHourHistogram(offset);
    });
  "##;

/// Maps to: CC `:1947-2646` `generateHtmlReport`.
fn generate_html_report(
    data: &AggregatedData,
    insights: &InsightResults,
) -> anyhow::Result<String> {
    let empty = Value::String(String::new());
    let empty_array = Value::Array(Vec::new());
    let section = |name: &str| insights.get(name).filter(|value| js_to_boolean(value));
    /// `value?.key` on a generated section.
    fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
        value.and_then(|value| value.get(key))
    }

    // Build At a Glance section (new 4-part format with links to sections)
    let at_a_glance = section("at_a_glance");
    let at_a_glance_html = match at_a_glance {
        Some(at_a_glance) => {
            let part = |key: &str, label: &str, href: &str, link: &str| -> anyhow::Result<String> {
                let value = at_a_glance.get(key).filter(|value| js_to_boolean(value));
                Ok(match value {
                    Some(value) => format!(
                        r#"<div class="glance-section"><strong>{label}:</strong> {} <a href="{href}" class="see-more">{link} →</a></div>"#,
                        escape_html_with_bold(Some(value))?
                    ),
                    None => String::new(),
                })
            };
            format!(
                r#"
    <div class="at-a-glance">
      <div class="glance-title">At a Glance</div>
      <div class="glance-sections">
        {}
        {}
        {}
        {}
      </div>
    </div>
    "#,
                part(
                    "whats_working",
                    "What's working",
                    "#section-wins",
                    "Impressive Things You Did"
                )?,
                part(
                    "whats_hindering",
                    "What's hindering you",
                    "#section-friction",
                    "Where Things Go Wrong"
                )?,
                part(
                    "quick_wins",
                    "Quick wins to try",
                    "#section-features",
                    "Features to Try"
                )?,
                part(
                    "ambitious_workflows",
                    "Ambitious workflows",
                    "#section-horizon",
                    "On the Horizon"
                )?,
            )
        }
        None => String::new(),
    };

    // Build project areas section
    let project_areas = js_nonempty_items(
        Some(js_or(
            field(insights.get("project_areas"), "areas"),
            &empty_array,
        )),
        "projectAreas",
    )?;
    let project_areas_html = if !project_areas.is_empty() {
        let mut areas = String::new();
        for area in project_areas {
            let name = escape_html(js_get(area, "name")?)?;
            let session_count = template_string(js_get(area, "session_count")?);
            let description = escape_html(js_get(area, "description")?)?;
            areas.push_str(&format!(
                r#"
        <div class="project-area">
          <div class="area-header">
            <span class="area-name">{name}</span>
            <span class="area-count">~{session_count} sessions</span>
          </div>
          <div class="area-desc">{description}</div>
        </div>
      "#
            ));
        }
        format!(
            r#"
    <h2 id="section-work">What You Work On</h2>
    <div class="project-areas">
      {areas}
    </div>
    "#
        )
    } else {
        String::new()
    };

    // Build interaction style section
    let interaction_style = insights.get("interaction_style");
    let interaction_html =
        match field(interaction_style, "narrative").filter(|value| js_to_boolean(value)) {
            Some(narrative) => {
                let narrative = markdown_to_html(narrative)?;
                let key_pattern = match field(interaction_style, "key_pattern")
                    .filter(|value| js_to_boolean(value))
                {
                    Some(key_pattern) => format!(
                        r#"<div class="key-insight"><strong>Key pattern:</strong> {}</div>"#,
                        escape_html(Some(key_pattern))?
                    ),
                    None => String::new(),
                };
                format!(
                    r#"
    <h2 id="section-usage">How You Use Claude Code</h2>
    <div class="narrative">
      {narrative}
      {key_pattern}
    </div>
    "#
                )
            }
            None => String::new(),
        };

    // Build what works section
    let what_works = insights.get("what_works");
    let workflows = match field(what_works, "impressive_workflows")
        .filter(|value| js_to_boolean(value))
    {
        Some(workflows) => js_nonempty_items(Some(workflows), "whatWorks.impressive_workflows")?,
        None => &[],
    };
    let what_works_html = if !workflows.is_empty() {
        let intro = intro_html(field(what_works, "intro"))?;
        let mut wins = String::new();
        for wf in workflows {
            let title = escape_html(Some(js_or(js_get(wf, "title")?, &empty)))?;
            let description = escape_html(Some(js_or(js_get(wf, "description")?, &empty)))?;
            wins.push_str(&format!(
                r#"
        <div class="big-win">
          <div class="big-win-title">{title}</div>
          <div class="big-win-desc">{description}</div>
        </div>
      "#
            ));
        }
        format!(
            r#"
    <h2 id="section-wins">Impressive Things You Did</h2>
    {intro}
    <div class="big-wins">
      {wins}
    </div>
    "#
        )
    } else {
        String::new()
    };

    // Build friction section
    let friction_analysis = insights.get("friction_analysis");
    let categories =
        match field(friction_analysis, "categories").filter(|value| js_to_boolean(value)) {
            Some(categories) => js_nonempty_items(Some(categories), "frictionAnalysis.categories")?,
            None => &[],
        };
    let friction_html = if !categories.is_empty() {
        let intro = intro_html(field(friction_analysis, "intro"))?;
        let mut cards = String::new();
        for cat in categories {
            let title = escape_html(Some(js_or(js_get(cat, "category")?, &empty)))?;
            let description = escape_html(Some(js_or(js_get(cat, "description")?, &empty)))?;
            let examples = match js_get(cat, "examples")?.filter(|value| js_to_boolean(value)) {
                Some(examples) => {
                    let examples =
                        js_map_items(Some(examples), "cat.examples.map")?.unwrap_or_default();
                    let items = examples
                        .iter()
                        .map(|ex| Ok(format!("<li>{}</li>", escape_html(Some(ex))?)))
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    format!(r#"<ul class="friction-examples">{}</ul>"#, items.join(""))
                }
                None => String::new(),
            };
            cards.push_str(&format!(
                r#"
        <div class="friction-category">
          <div class="friction-title">{title}</div>
          <div class="friction-desc">{description}</div>
          {examples}
        </div>
      "#
            ));
        }
        format!(
            r#"
    <h2 id="section-friction">Where Things Go Wrong</h2>
    {intro}
    <div class="friction-categories">
      {cards}
    </div>
    "#
        )
    } else {
        String::new()
    };

    // Build suggestions section
    let suggestions = section("suggestions");
    /// `suggestions.key && suggestions.key.length > 0`, then its `map`.
    fn items<'a>(suggestions: &'a Value, key: &str) -> anyhow::Result<&'a [Value]> {
        match suggestions.get(key).filter(|value| js_to_boolean(value)) {
            Some(items) => js_nonempty_items(Some(items), &format!("suggestions.{key}")),
            None => Ok(&[]),
        }
    }
    let suggestions_html = match suggestions {
        Some(suggestions) => {
            let additions = items(suggestions, "claude_md_additions")?;
            let additions_html = if !additions.is_empty() {
                let mut rows = String::new();
                for (i, add) in additions.iter().enumerate() {
                    let fallback = Value::String("Add to CLAUDE.md".to_string());
                    let scaffold = escape_html(Some(js_or(
                        js_get(add, "prompt_scaffold")?,
                        js_or(js_get(add, "where")?, &fallback),
                    )))?;
                    let addition = escape_html(js_get(add, "addition")?)?;
                    let why = escape_html(js_get(add, "why")?)?;
                    rows.push_str(&format!(
                        r#"
        <div class="claude-md-item">
          <input type="checkbox" id="cmd-{i}" class="cmd-checkbox" checked data-text="{scaffold}\n\n{addition}">
          <label for="cmd-{i}">
            <code class="cmd-code">{addition}</code>
            <button class="copy-btn" onclick="copyCmdItem({i})">Copy</button>
          </label>
          <div class="cmd-why">{why}</div>
        </div>
      "#
                    ));
                }
                format!(
                    r#"
    <h2 id="section-features">Existing CC Features to Try</h2>
    <div class="claude-md-section">
      <h3>Suggested CLAUDE.md Additions</h3>
      <p style="font-size: 12px; color: #64748b; margin-bottom: 12px;">Just copy this into Claude Code to add it to your CLAUDE.md.</p>
      <div class="claude-md-actions">
        <button class="copy-all-btn" onclick="copyAllCheckedClaudeMd()">Copy All Checked</button>
      </div>
      {rows}
    </div>
    "#
                )
            } else {
                String::new()
            };

            let features = items(suggestions, "features_to_try")?;
            let features_html = if !features.is_empty() {
                let mut cards = String::new();
                for feat in features {
                    let title = escape_html(Some(js_or(js_get(feat, "feature")?, &empty)))?;
                    let one_liner = escape_html(Some(js_or(js_get(feat, "one_liner")?, &empty)))?;
                    let why = escape_html(Some(js_or(js_get(feat, "why_for_you")?, &empty)))?;
                    let examples =
                        match js_get(feat, "example_code")?.filter(|value| js_to_boolean(value)) {
                            Some(example_code) => format!(
                                r#"
          <div class="feature-examples">
            <div class="feature-example">
              <div class="example-code-row">
                <code class="example-code">{}</code>
                <button class="copy-btn" onclick="copyText(this)">Copy</button>
              </div>
            </div>
          </div>
          "#,
                                escape_html(Some(example_code))?
                            ),
                            None => String::new(),
                        };
                    cards.push_str(&format!(
                        r#"
        <div class="feature-card">
          <div class="feature-title">{title}</div>
          <div class="feature-oneliner">{one_liner}</div>
          <div class="feature-why"><strong>Why for you:</strong> {why}</div>
          {examples}
        </div>
      "#
                    ));
                }
                format!(
                    r#"
    <p style="font-size: 13px; color: #64748b; margin-bottom: 12px;">Just copy this into Claude Code and it'll set it up for you.</p>
    <div class="features-section">
      {cards}
    </div>
    "#
                )
            } else {
                String::new()
            };

            let patterns = items(suggestions, "usage_patterns")?;
            let patterns_html = if !patterns.is_empty() {
                let mut cards = String::new();
                for pat in patterns {
                    let title = escape_html(Some(js_or(js_get(pat, "title")?, &empty)))?;
                    let summary = escape_html(Some(js_or(js_get(pat, "suggestion")?, &empty)))?;
                    let detail = match js_get(pat, "detail")?.filter(|value| js_to_boolean(value)) {
                        Some(detail) => format!(
                            r#"<div class="pattern-detail">{}</div>"#,
                            escape_html(Some(detail))?
                        ),
                        None => String::new(),
                    };
                    let prompt = match js_get(pat, "copyable_prompt")?
                        .filter(|value| js_to_boolean(value))
                    {
                        Some(copyable_prompt) => format!(
                            r#"
          <div class="copyable-prompt-section">
            <div class="prompt-label">Paste into Claude Code:</div>
            <div class="copyable-prompt-row">
              <code class="copyable-prompt">{}</code>
              <button class="copy-btn" onclick="copyText(this)">Copy</button>
            </div>
          </div>
          "#,
                            escape_html(Some(copyable_prompt))?
                        ),
                        None => String::new(),
                    };
                    cards.push_str(&format!(
                        r#"
        <div class="pattern-card">
          <div class="pattern-title">{title}</div>
          <div class="pattern-summary">{summary}</div>
          {detail}
          {prompt}
        </div>
      "#
                    ));
                }
                format!(
                    r#"
    <h2 id="section-patterns">New Ways to Use Claude Code</h2>
    <p style="font-size: 13px; color: #64748b; margin-bottom: 12px;">Just copy this into Claude Code and it'll walk you through it.</p>
    <div class="patterns-section">
      {cards}
    </div>
    "#
                )
            } else {
                String::new()
            };

            format!(
                r#"
    {additions_html}
    {features_html}
    {patterns_html}
    "#
            )
        }
        None => String::new(),
    };

    // Build On the Horizon section
    let horizon_data = insights.get("on_the_horizon");
    let opportunities = match field(horizon_data, "opportunities")
        .filter(|value| js_to_boolean(value))
    {
        Some(opportunities) => js_nonempty_items(Some(opportunities), "horizonData.opportunities")?,
        None => &[],
    };
    let horizon_html = if !opportunities.is_empty() {
        let intro = intro_html(field(horizon_data, "intro"))?;
        let mut cards = String::new();
        for opp in opportunities {
            let title = escape_html(Some(js_or(js_get(opp, "title")?, &empty)))?;
            let possible = escape_html(Some(js_or(js_get(opp, "whats_possible")?, &empty)))?;
            let tip = match js_get(opp, "how_to_try")?.filter(|value| js_to_boolean(value)) {
                Some(how_to_try) => format!(
                    r#"<div class="horizon-tip"><strong>Getting started:</strong> {}</div>"#,
                    escape_html(Some(how_to_try))?
                ),
                None => String::new(),
            };
            let prompt = match js_get(opp, "copyable_prompt")?.filter(|value| js_to_boolean(value))
            {
                Some(copyable_prompt) => format!(
                    r#"<div class="pattern-prompt"><div class="prompt-label">Paste into Claude Code:</div><code>{}</code><button class="copy-btn" onclick="copyText(this)">Copy</button></div>"#,
                    escape_html(Some(copyable_prompt))?
                ),
                None => String::new(),
            };
            cards.push_str(&format!(
                r#"
        <div class="horizon-card">
          <div class="horizon-title">{title}</div>
          <div class="horizon-possible">{possible}</div>
          {tip}
          {prompt}
        </div>
      "#
            ));
        }
        format!(
            r#"
    <h2 id="section-horizon">On the Horizon</h2>
    {intro}
    <div class="horizon-section">
      {cards}
    </div>
    "#
        )
    } else {
        String::new()
    };

    // Build Team Feedback section (collapsible, internal audience only)
    let internal = has_internal_capability(InternalCapability::Commands);
    let cc_improvements: &[Value] = if internal {
        js_nonempty_items(
            Some(js_or(
                field(insights.get("cc_team_improvements"), "improvements"),
                &empty_array,
            )),
            "ccImprovements",
        )?
    } else {
        &[]
    };
    let model_improvements: &[Value] = if internal {
        js_nonempty_items(
            Some(js_or(
                field(insights.get("model_behavior_improvements"), "improvements"),
                &empty_array,
            )),
            "modelImprovements",
        )?
    } else {
        &[]
    };
    let team_feedback_html = if !cc_improvements.is_empty() || !model_improvements.is_empty() {
        let feedback_section =
            |items: &[Value], heading: &str, card_class: &str| -> anyhow::Result<String> {
                if items.is_empty() {
                    return Ok(String::new());
                }
                let mut cards = String::new();
                for imp in items {
                    let title = escape_html(Some(js_or(js_get(imp, "title")?, &empty)))?;
                    let detail = escape_html(Some(js_or(js_get(imp, "detail")?, &empty)))?;
                    let evidence =
                        match js_get(imp, "evidence")?.filter(|value| js_to_boolean(value)) {
                            Some(evidence) => format!(
                                r#"<div class="feedback-evidence"><em>Evidence:</em> {}</div>"#,
                                escape_html(Some(evidence))?
                            ),
                            None => String::new(),
                        };
                    cards.push_str(&format!(
                        r#"
            <div class="feedback-card {card_class}">
              <div class="feedback-title">{title}</div>
              <div class="feedback-detail">{detail}</div>
              {evidence}
            </div>
          "#
                    ));
                }
                Ok(format!(
                    r#"
    <div class="collapsible-section">
      <div class="collapsible-header" onclick="toggleCollapsible(this)">
        <span class="collapsible-arrow">▶</span>
        <h3>{heading}</h3>
      </div>
      <div class="collapsible-content">
        <div class="suggestions-section">
          {cards}
        </div>
      </div>
    </div>
    "#
                ))
            };
        format!(
            r#"
    <h2 id="section-feedback" class="feedback-header">Closing the Loop: Feedback for Other Teams</h2>
    <p class="feedback-intro">Suggestions for the CC product and model teams based on your usage patterns. Click to expand.</p>
    {}
    {}
    "#,
            feedback_section(
                cc_improvements,
                "Product Improvements for CC Team",
                "team-card"
            )?,
            feedback_section(
                model_improvements,
                "Model Behavior Improvements",
                "model-card"
            )?,
        )
    } else {
        String::new()
    };

    // Build Fun Ending section
    let fun_ending = insights.get("fun_ending");
    let fun_ending_html = match field(fun_ending, "headline").filter(|value| js_to_boolean(value)) {
        Some(headline) => {
            let headline = escape_html(Some(headline))?;
            let detail = match field(fun_ending, "detail").filter(|value| js_to_boolean(value)) {
                Some(detail) => format!(
                    r#"<div class="fun-detail">{}</div>"#,
                    escape_html(Some(detail))?
                ),
                None => String::new(),
            };
            format!(
                r#"
    <div class="fun-ending">
      <div class="fun-headline">"{headline}"</div>
      {detail}
    </div>
    "#
            )
        }
        None => String::new(),
    };

    let hour_counts_json = get_hour_counts_json(&data.message_hours);
    let locale_number =
        |value: f64| crate::utils::mcp_output_storage::format_us_locale_number(value as usize);
    let number = javascript_number_to_string;

    let scanned = match data.total_sessions_scanned {
        Some(scanned) if scanned != 0.0 && scanned > data.total_sessions => {
            format!(" ({} total)", locale_number(scanned))
        }
        _ => String::new(),
    };
    let multi_clauding_html = if data.multi_clauding.overlap_events == 0.0 {
        r#"
        <p style="font-size: 14px; color: #64748b; padding: 8px 0;">
          No parallel session usage detected. You typically work with one Claude Code session at a time.
        </p>
      "#
        .to_string()
    } else {
        format!(
            r##"
        <div style="display: flex; gap: 24px; margin: 12px 0;">
          <div style="text-align: center;">
            <div style="font-size: 24px; font-weight: 700; color: #7c3aed;">{}</div>
            <div style="font-size: 11px; color: #64748b; text-transform: uppercase;">Overlap Events</div>
          </div>
          <div style="text-align: center;">
            <div style="font-size: 24px; font-weight: 700; color: #7c3aed;">{}</div>
            <div style="font-size: 11px; color: #64748b; text-transform: uppercase;">Sessions Involved</div>
          </div>
          <div style="text-align: center;">
            <div style="font-size: 24px; font-weight: 700; color: #7c3aed;">{}%</div>
            <div style="font-size: 11px; color: #64748b; text-transform: uppercase;">Of Messages</div>
          </div>
        </div>
        <p style="font-size: 13px; color: #475569; margin-top: 12px;">
          You run multiple Claude Code sessions simultaneously. Multi-clauding is detected when sessions
          overlap in time, suggesting parallel workflows.
        </p>
      "##,
            number(data.multi_clauding.overlap_events),
            number(data.multi_clauding.sessions_involved),
            number(if data.total_messages > 0.0 {
                math_round((100.0 * data.multi_clauding.user_messages_during) / data.total_messages)
            } else {
                0.0
            }),
        )
    };
    let tool_errors_html = if !data.tool_error_categories.is_empty() {
        generate_bar_chart(&data.tool_error_categories, "#dc2626", 6, None)
    } else {
        "<p class=\"empty\">No tool errors</p>".to_string()
    };
    let to_fixed = |value: f64| ryu_js::Buffer::new().format_to_fixed(value, 1).to_string();

    let mut html = String::new();
    html.push_str(
        r#"<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8">
  <title>Claude Code Insights</title>
  <link href="https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&display=swap" rel="stylesheet">
  <style>"#,
    );
    html.push_str(REPORT_CSS);
    html.push_str(&format!(
        r##"</style>
</head>
<body>
  <div class="container">
    <h1>Claude Code Insights</h1>
    <p class="subtitle">{} messages across {} sessions{scanned} | {} to {}</p>

    {at_a_glance_html}

    <nav class="nav-toc">
      <a href="#section-work">What You Work On</a>
      <a href="#section-usage">How You Use CC</a>
      <a href="#section-wins">Impressive Things</a>
      <a href="#section-friction">Where Things Go Wrong</a>
      <a href="#section-features">Features to Try</a>
      <a href="#section-patterns">New Usage Patterns</a>
      <a href="#section-horizon">On the Horizon</a>
      <a href="#section-feedback">Team Feedback</a>
    </nav>

    <div class="stats-row">
      <div class="stat"><div class="stat-value">{}</div><div class="stat-label">Messages</div></div>
      <div class="stat"><div class="stat-value">+{}/-{}</div><div class="stat-label">Lines</div></div>
      <div class="stat"><div class="stat-value">{}</div><div class="stat-label">Files</div></div>
      <div class="stat"><div class="stat-value">{}</div><div class="stat-label">Days</div></div>
      <div class="stat"><div class="stat-value">{}</div><div class="stat-label">Msgs/Day</div></div>
    </div>

    {project_areas_html}

    <div class="charts-row">
      <div class="chart-card">
        <div class="chart-title">What You Wanted</div>
        {}
      </div>
      <div class="chart-card">
        <div class="chart-title">Top Tools Used</div>
        {}
      </div>
    </div>

    <div class="charts-row">
      <div class="chart-card">
        <div class="chart-title">Languages</div>
        {}
      </div>
      <div class="chart-card">
        <div class="chart-title">Session Types</div>
        {}
      </div>
    </div>

    {interaction_html}

    <!-- Response Time Distribution -->
    <div class="chart-card" style="margin: 24px 0;">
      <div class="chart-title">User Response Time Distribution</div>
      {}
      <div style="font-size: 12px; color: #64748b; margin-top: 8px;">
        Median: {}s &bull; Average: {}s
      </div>
    </div>

    <!-- Multi-clauding Section (matching Python reference) -->
    <div class="chart-card" style="margin: 24px 0;">
      <div class="chart-title">Multi-Clauding (Parallel Sessions)</div>
      {multi_clauding_html}
    </div>

    <!-- Time of Day & Tool Errors -->
    <div class="charts-row">
      <div class="chart-card">
        <div class="chart-title" style="display: flex; align-items: center; gap: 12px;">
          User Messages by Time of Day
          <select id="timezone-select" style="font-size: 12px; padding: 4px 8px; border-radius: 4px; border: 1px solid #e2e8f0;">
            <option value="0">PT (UTC-8)</option>
            <option value="3">ET (UTC-5)</option>
            <option value="8">London (UTC)</option>
            <option value="9">CET (UTC+1)</option>
            <option value="17">Tokyo (UTC+9)</option>
            <option value="custom">Custom offset...</option>
          </select>
          <input type="number" id="custom-offset" placeholder="UTC offset" style="display: none; width: 80px; font-size: 12px; padding: 4px; border-radius: 4px; border: 1px solid #e2e8f0;">
        </div>
        {}
      </div>
      <div class="chart-card">
        <div class="chart-title">Tool Errors Encountered</div>
        {tool_errors_html}
      </div>
    </div>

    {what_works_html}

    <div class="charts-row">
      <div class="chart-card">
        <div class="chart-title">What Helped Most (Claude's Capabilities)</div>
        {}
      </div>
      <div class="chart-card">
        <div class="chart-title">Outcomes</div>
        {}
      </div>
    </div>

    {friction_html}

    <div class="charts-row">
      <div class="chart-card">
        <div class="chart-title">Primary Friction Types</div>
        {}
      </div>
      <div class="chart-card">
        <div class="chart-title">Inferred Satisfaction (model-estimated)</div>
        {}
      </div>
    </div>

    {suggestions_html}

    {horizon_html}

    {fun_ending_html}

    {team_feedback_html}
  </div>
  <script>"##,
        locale_number(data.total_messages),
        number(data.total_sessions),
        data.date_range.start,
        data.date_range.end,
        locale_number(data.total_messages),
        locale_number(data.total_lines_added),
        locale_number(data.total_lines_removed),
        number(data.total_files_modified),
        number(data.days_active),
        number(data.messages_per_day),
        generate_bar_chart(&data.goal_categories, "#2563eb", 6, None),
        generate_bar_chart(&data.tool_counts, "#0891b2", 6, None),
        generate_bar_chart(&data.languages, "#10b981", 6, None),
        generate_bar_chart(&data.session_types, "#8b5cf6", 6, None),
        generate_response_time_histogram(&data.user_response_times),
        to_fixed(data.median_response_time),
        to_fixed(data.avg_response_time),
        generate_time_of_day_chart(&data.message_hours),
        generate_bar_chart(&data.success, "#16a34a", 6, None),
        generate_bar_chart(&data.outcomes, "#8b5cf6", 6, Some(OUTCOME_ORDER)),
        generate_bar_chart(&data.friction, "#dc2626", 6, None),
        generate_bar_chart(&data.satisfaction, "#eab308", 6, Some(SATISFACTION_ORDER)),
    ));
    html.push_str(REPORT_JS_BEFORE_HOUR_COUNTS);
    html.push_str(&hour_counts_json);
    html.push_str(REPORT_JS_AFTER_HOUR_COUNTS);
    html.push_str("</script>\n</body>\n</html>");
    Ok(html)
}

/// A section intro: `${data.intro ? `<p class="section-intro">${escapeHtml(data.intro)}</p>` : ''}`.
fn intro_html(intro: Option<&Value>) -> anyhow::Result<String> {
    Ok(match intro.filter(|value| js_to_boolean(value)) {
        Some(intro) => format!(
            r#"<p class="section-intro">{}</p>"#,
            escape_html(Some(intro))?
        ),
        None => String::new(),
    })
}

// ============================================================================
// Export Types & Functions
// ============================================================================

/// Maps to: CC `InsightsExport.metadata` (`:2656-2663`).
#[derive(Clone, Debug, Serialize)]
pub struct InsightsExportMetadata {
    pub username: String,
    pub generated_at: String,
    pub claude_code_version: String,
    pub date_range: DateRange,
    pub session_count: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_hosts_collected: Option<Vec<String>>,
}

/// Maps to: CC `InsightsExport.facets_summary` (`:2666-2672`).
#[derive(Clone, Debug, Serialize)]
pub struct FacetsSummary {
    pub total: f64,
    pub goal_categories: IndexMap<String, f64>,
    pub outcomes: IndexMap<String, f64>,
    pub satisfaction: IndexMap<String, f64>,
    pub friction: IndexMap<String, f64>,
}

/// Maps to: CC `:2655-2673` `InsightsExport`, the structured export format
/// for claudescope consumption.
#[derive(Clone, Debug, Serialize)]
pub struct InsightsExport {
    pub metadata: InsightsExportMetadata,
    pub aggregated_data: AggregatedData,
    pub insights: InsightResults,
    pub facets_summary: FacetsSummary,
}

/// Maps to: CC `:2675-2737` `buildExportData`: the export of values already
/// computed (CC's background S3 upload, which has no caller).
pub fn build_export_data(
    data: &AggregatedData,
    insights: &InsightResults,
    facets: &IndexMap<String, SessionFacets>,
    remote_stats: Option<&RemoteStats>,
) -> InsightsExport {
    let remote_hosts_collected = remote_stats.map(|remote_stats| {
        remote_stats
            .hosts
            .iter()
            .filter(|host| host.session_count > 0.0)
            .map(|host| host.name.clone())
            .collect::<Vec<_>>()
    });

    let mut facets_summary = FacetsSummary {
        total: facets.len() as f64,
        goal_categories: IndexMap::new(),
        outcomes: IndexMap::new(),
        satisfaction: IndexMap::new(),
        friction: IndexMap::new(),
    };
    for f in facets.values() {
        for (cat, count) in safe_entries(f.get("goal_categories")) {
            add_facet_count(&mut facets_summary.goal_categories, &cat, count);
        }
        *facets_summary
            .outcomes
            .entry(template_string(f.get("outcome")))
            .or_insert(0.0) += 1.0;
        for (level, count) in safe_entries(f.get("user_satisfaction_counts")) {
            add_facet_count(&mut facets_summary.satisfaction, &level, count);
        }
        for (friction_type, count) in safe_entries(f.get("friction_counts")) {
            add_facet_count(&mut facets_summary.friction, &friction_type, count);
        }
    }

    let env = |key: &str| crate::utils::process_env::var(key).truthy();
    InsightsExport {
        metadata: InsightsExportMetadata {
            username: env("SAFEUSER")
                .or_else(|| env("USER"))
                .unwrap_or_else(|| "unknown".to_string()),
            // The current time is always within the `Date` range.
            generated_at: crate::utils::js_date::date_to_iso_string(
                chrono::Utc::now().timestamp_millis() as f64,
            )
            .unwrap_or_default(),
            claude_code_version: crate::utils::auto_updater::current_version(),
            date_range: data.date_range.clone(),
            session_count: data.total_sessions,
            remote_hosts_collected: remote_hosts_collected.filter(|hosts| !hosts.is_empty()),
        },
        aggregated_data: data.clone(),
        insights: insights.clone(),
        facets_summary,
    }
}

// ============================================================================
// Lite Session Scanning
// ============================================================================

/// Maps to: CC `:2743-2748` `LiteSessionInfo`, without its `size`, which
/// nothing reads.
#[derive(Clone, Debug)]
struct LiteSessionInfo {
    session_id: String,
    path: PathBuf,
    mtime: std::time::SystemTime,
}

/// Maps to: CC `:2750-2789` `scanAllSessions`: every project directory's
/// session files, from filesystem metadata only (no JSONL parsing), newest
/// mtime first.
fn scan_all_sessions() -> Vec<LiteSessionInfo> {
    let projects_dir = crate::utils::session_storage::get_projects_dir();

    let Ok(dirents) = std::fs::read_dir(&projects_dir) else {
        return Vec::new();
    };

    let project_dirs = dirents
        .filter_map(Result::ok)
        .filter(|dirent| dirent.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|dirent| projects_dir.join(dirent.file_name()))
        .collect::<Vec<_>>();

    let mut all_sessions = Vec::new();

    for project_dir in &project_dirs {
        let session_files =
            crate::utils::session_storage::get_session_files_with_mtime(project_dir);
        for (session_id, file_info) in session_files {
            all_sessions.push(LiteSessionInfo {
                session_id,
                path: file_info.path,
                mtime: file_info.mtime,
            });
        }
    }

    // Sort by mtime descending (most recent first)
    all_sessions.sort_by(|a, b| b.mtime.cmp(&a.mtime));
    all_sessions
}

// ============================================================================
// Main Function
// ============================================================================

/// Maps to: CC `generateUsageReport`'s result (`:2798-2804`).
pub struct UsageReport {
    pub insights: InsightResults,
    pub html_path: PathBuf,
    pub data: AggregatedData,
    pub remote_stats: Option<RemoteStats>,
    pub facets: IndexMap<String, SessionFacets>,
}

/// Maps to: CC `generateUsageReport`'s `isMetaSession` (`:2846-2861`): an
/// /insights meta-session (facet extraction API calls get logged as
/// sessions).
fn is_meta_session(log: &LogOption) -> bool {
    log.messages.iter().take(5).any(|msg| {
        msg.get("type").and_then(Value::as_str) == Some("user")
            && msg
                .get("message")
                .filter(|message| js_to_boolean(message))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str)
                .is_some_and(|content| {
                    content.contains("RESPOND WITH ONLY A VALID JSON OBJECT")
                        || content.contains("record_facets")
                })
    })
}

/// Maps to: CC `generateUsageReport`'s `isSubstantiveSession`
/// (`:2919-2925`): at least two user messages and a minute.
fn is_substantive_session(meta: &SessionMeta) -> bool {
    // Skip sessions with very few user messages
    if meta.user_message_count < 2.0 {
        return false;
    }
    // Skip very short sessions (< 1 minute)
    if meta.duration_minutes < 1.0 {
        return false;
    }
    true
}

/// Maps to: CC `generateUsageReport`'s `isMinimalSession` (`:2975-2981`):
/// warmup_minimal is the session's ONLY goal category (matching Python's
/// is_minimal).
fn is_minimal_session(facets: &IndexMap<String, SessionFacets>, session_id: &str) -> bool {
    let Some(session_facets) = facets.get(session_id) else {
        return false;
    };
    let cats = session_facets.get("goal_categories");
    // `cats[k] ?? 0`
    let count = |key: &str| match cats {
        Some(Value::Object(object)) => object.get(key),
        Some(Value::Array(items)) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    };
    let cat_keys = safe_keys(cats)
        .into_iter()
        .filter(|k| count(k).map_or(0.0, js_to_number) > 0.0)
        .collect::<Vec<_>>();
    cat_keys.len() == 1 && cat_keys[0] == "warmup_minimal"
}

/// `Promise.all(items.map(save))`: every write is made, and the first that
/// failed rejects.
fn save_all<T>(items: &[T], save: impl Fn(&T) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let mut first_error = None;
    for item in items {
        if let Err(error) = save(item) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Maps to: CC `:2796-3023` `generateUsageReport`. The file I/O CC awaits
/// runs on blocking workers (module docs), each re-entering the caller's
/// async stores (PORTING A5).
pub async fn generate_usage_report(collect_remote: bool) -> anyhow::Result<UsageReport> {
    let mut remote_stats = None;

    // Optionally collect data from remote hosts first (internal audience)
    if INTERNAL_INFRASTRUCTURE_PORTED
        && has_internal_capability(InternalCapability::Commands)
        && collect_remote
    {
        let dest_dir = crate::utils::env_utils::get_claude_config_home_dir().join("projects");
        remote_stats = Some(collect_all_remote_host_data(&dest_dir).await?);
    }

    // Phases 1 and 2 and the cached facets read every session file and the
    // caches; CC awaits that I/O and yields to its event loop between
    // batches to keep the UI responsive.
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let (total_sessions_scanned, substantive_metas, mut facets, to_extract) =
        tokio::task::spawn_blocking(move || {
            async_context.sync_scope(|| -> anyhow::Result<_> {
                // Phase 1: Lite scan — filesystem metadata only (no JSONL
                // parsing)
                let all_scanned_sessions = scan_all_sessions();
                let total_sessions_scanned = all_scanned_sessions.len() as f64;

                // Phase 2: Load SessionMeta — use cache where available,
                // parse only uncached
                const MAX_SESSIONS_TO_LOAD: usize = 200;
                let mut all_metas: Vec<SessionMeta> = Vec::new();
                let mut uncached_sessions: Vec<&LiteSessionInfo> = Vec::new();

                for session_info in &all_scanned_sessions {
                    match load_cached_session_meta(&session_info.session_id) {
                        Some(cached) => all_metas.push(cached),
                        None if uncached_sessions.len() < MAX_SESSIONS_TO_LOAD => {
                            uncached_sessions.push(session_info)
                        }
                        None => {}
                    }
                }

                // Load full message data only for uncached sessions and
                // compute SessionMeta
                let mut logs_for_facets: IndexMap<String, LogOption> = IndexMap::new();

                // Load uncached sessions in batches
                const LOAD_BATCH_SIZE: usize = 10;
                for batch in uncached_sessions.chunks(LOAD_BATCH_SIZE) {
                    let batch_results = batch
                        .iter()
                        .map(|session_info| {
                            crate::utils::session_storage::load_all_logs_from_session_file(
                                &session_info.path,
                                None,
                            )
                        })
                        .collect::<Vec<_>>();
                    // Collect metas synchronously, then save them
                    // (independent writes)
                    let mut metas_to_save = Vec::new();
                    for logs in batch_results {
                        for log in logs {
                            if is_meta_session(&log) || !has_valid_dates(&log) {
                                continue;
                            }
                            let meta = log_to_session_meta(&log);
                            all_metas.push(meta.clone());
                            // Keep the log around for potential facet
                            // extraction
                            logs_for_facets.insert(meta.session_id.clone(), log);
                            metas_to_save.push(meta);
                        }
                    }
                    save_all(&metas_to_save, save_session_meta)?;
                }

                // Deduplicate session branches (keep the one with most user
                // messages per session_id). This prevents inflated totals
                // when a session has multiple conversation branches.
                let mut best_by_session: IndexMap<String, SessionMeta> = IndexMap::new();
                for meta in all_metas {
                    let replace = match best_by_session.get(&meta.session_id) {
                        None => true,
                        Some(existing) => {
                            meta.user_message_count > existing.user_message_count
                                || (meta.user_message_count == existing.user_message_count
                                    && meta.duration_minutes > existing.duration_minutes)
                        }
                    };
                    if replace {
                        best_by_session.insert(meta.session_id.clone(), meta);
                    }
                }
                // Replace all_metas with the deduplicated list and remove
                // unused logs from logs_for_facets.
                logs_for_facets.retain(|session_id, _| best_by_session.contains_key(session_id));
                let mut all_metas = best_by_session.into_values().collect::<Vec<_>>();

                // Sort all metas by start_time descending (most recent
                // first)
                all_metas.sort_by(|a, b| {
                    crate::tools::grep_tool::javascript_locale_compare(&b.start_time, &a.start_time)
                });

                // Pre-filter obviously minimal sessions to save API calls
                // (matching Python's substantive filtering concept)
                let substantive_metas = all_metas
                    .into_iter()
                    .filter(is_substantive_session)
                    .collect::<Vec<_>>();

                // Phase 3: Facet extraction — only for sessions without
                // cached facets
                let mut facets: IndexMap<String, SessionFacets> = IndexMap::new();
                let mut to_extract: Vec<(LogOption, String)> = Vec::new();
                const MAX_FACET_EXTRACTIONS: usize = 50;

                // Load cached facets for all substantive sessions. A
                // session's log is taken, not borrowed: each session appears
                // once.
                for meta in &substantive_metas {
                    match load_cached_facets(&meta.session_id) {
                        Some(cached) => {
                            facets.insert(meta.session_id.clone(), cached);
                        }
                        None => {
                            if logs_for_facets.contains_key(&meta.session_id)
                                && to_extract.len() < MAX_FACET_EXTRACTIONS
                                && let Some(log) = logs_for_facets.swap_remove(&meta.session_id)
                            {
                                to_extract.push((log, meta.session_id.clone()));
                            }
                        }
                    }
                }

                Ok((
                    total_sessions_scanned,
                    substantive_metas,
                    facets,
                    to_extract,
                ))
            })
        })
        .await??;

    // Extract facets for sessions that need them (50 concurrent)
    const CONCURRENCY: usize = 50;
    for batch in to_extract.chunks(CONCURRENCY) {
        let results = futures::future::join_all(batch.iter().map(|(log, session_id)| async move {
            (
                session_id.as_str(),
                extract_facets_from_api(log, session_id).await,
            )
        }))
        .await;
        // Collect facets synchronously, then save them (independent writes)
        let mut facets_to_save = Vec::new();
        for (session_id, new_facets) in results {
            if let Some(new_facets) = new_facets {
                facets.insert(session_id.to_string(), new_facets.clone());
                facets_to_save.push(new_facets);
            }
        }
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        tokio::task::spawn_blocking(move || {
            async_context.sync_scope(|| save_all(&facets_to_save, save_facets))
        })
        .await??;
    }

    // Filter out warmup/minimal sessions (matching Python's is_minimal)
    let substantive_sessions = substantive_metas
        .iter()
        .filter(|s| !is_minimal_session(&facets, &s.session_id))
        .cloned()
        .collect::<Vec<_>>();

    let substantive_facets = facets
        .iter()
        .filter(|(session_id, _)| !is_minimal_session(&facets, session_id))
        .map(|(session_id, f)| (session_id.clone(), f.clone()))
        .collect::<IndexMap<_, _>>();

    let mut aggregated = aggregate_data(&substantive_sessions, &substantive_facets);
    aggregated.total_sessions_scanned = Some(total_sessions_scanned);

    // Generate parallel insights from Claude (6 sections)
    let insights = generate_parallel_insights(&aggregated, &facets).await?;

    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let (aggregated, insights, html_path) = tokio::task::spawn_blocking(move || {
        async_context.sync_scope(|| -> anyhow::Result<_> {
            // Generate HTML report
            let html_report = generate_html_report(&aggregated, &insights)?;

            // Save reports. The directory may already exist.
            let _ = std::fs::create_dir_all(get_data_dir());

            let html_path = get_data_dir().join("report.html");
            write_private_file(&html_path, &html_report)?;
            Ok((aggregated, insights, html_path))
        })
    })
    .await??;

    Ok(UsageReport {
        insights,
        html_path,
        data: aggregated,
        remote_stats,
        facets: substantive_facets,
    })
}

/// Maps to: CC `:3025-3029` `safeEntries`: `obj ? Object.entries(obj) : []`
/// over the model's JSON, in JS key order (an array's are its indices).
fn safe_entries(obj: Option<&Value>) -> Vec<(String, &Value)> {
    match obj {
        Some(Value::Object(object)) => ecmascript_object_entries(object.iter())
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => Vec::new(),
    }
}

/// Maps to: CC `:3031-3033` `safeKeys`: `obj ? Object.keys(obj) : []`.
fn safe_keys(obj: Option<&Value>) -> Vec<String> {
    safe_entries(obj).into_iter().map(|(key, _)| key).collect()
}

// ============================================================================
// Command Definition
// ============================================================================

/// Maps to: CC `:3039-3182` `usageReport.getPromptForCommand`: the report,
/// then the prompt that has the model show the user the link to it.
pub async fn get_prompt_for_command(args: String) -> anyhow::Result<Vec<UserContent>> {
    let internal = has_internal_capability(InternalCapability::Commands);
    let mut collect_remote = false;
    let mut remote_hosts: Vec<String> = Vec::new();
    let mut has_remote_hosts = false;

    if INTERNAL_INFRASTRUCTURE_PORTED && internal {
        // Parse --homespaces flag
        collect_remote = args.contains("--homespaces");

        // Check for available remote hosts
        remote_hosts = get_running_remote_hosts().await;
        has_remote_hosts = !remote_hosts.is_empty();

        // Show collection message if collecting
        if collect_remote && has_remote_hosts {
            eprintln!(
                "Collecting sessions from {} homespace(s): {}...",
                remote_hosts.len(),
                remote_hosts.join(", ")
            );
        }
    }

    let UsageReport {
        insights,
        html_path,
        data,
        remote_stats,
        ..
    } = generate_usage_report(collect_remote).await?;

    let mut report_url = format!("file://{}", html_path.display());
    let mut upload_hint = String::new();

    // `@cometix offset:` never taken (INTERNAL_INFRASTRUCTURE_PORTED).
    if INTERNAL_INFRASTRUCTURE_PORTED && internal {
        // Try to upload to S3
        let now =
            crate::utils::js_date::date_to_iso_string(chrono::Utc::now().timestamp_millis() as f64)
                .unwrap_or_default();
        let timestamp = now
            .replace(['-', ':'], "")
            .replacen('T', "_", 1)
            .chars()
            .take(15)
            .collect::<String>();
        let env = |key: &str| crate::utils::process_env::var(key).truthy();
        let username = env("SAFEUSER")
            .or_else(|| env("USER"))
            .unwrap_or_else(|| "unknown".to_string());
        let filename = format!("{username}_insights_{timestamp}.html");
        let s3_path = format!("s3://anthropic-serve/atamkin/cc-user-reports/{filename}");
        let s3_url = format!(
            "https://s3-frontend.infra.ant.dev/anthropic-serve/atamkin/cc-user-reports/{filename}"
        );

        report_url = s3_url.clone();
        // `execFileSync` throws when the command fails or times out.
        let upload = crate::utils::exec_file_no_throw::exec_file_no_throw(
            "ff",
            &["cp", &html_path.to_string_lossy(), &s3_path],
            std::time::Duration::from_millis(60000),
        );
        if upload.code != 0 {
            // Upload failed - fall back to local file and show upload command
            report_url = format!("file://{}", html_path.display());
            upload_hint = format!(
                "\nAutomatic upload failed. Are you on the boron namespace? Try `use-bo` and ensure you've run `sso`.\nTo share, run: ff cp {} {s3_path}\nThen access at: {s3_url}",
                html_path.display()
            );
        }
    }

    // Build header with stats
    let locale_number =
        |value: f64| crate::utils::mcp_output_storage::format_us_locale_number(value as usize);
    let session_label = match data.total_sessions_scanned {
        Some(scanned) if scanned != 0.0 && scanned > data.total_sessions => format!(
            "{} sessions total · {} analyzed",
            locale_number(scanned),
            javascript_number_to_string(data.total_sessions)
        ),
        _ => format!(
            "{} sessions",
            javascript_number_to_string(data.total_sessions)
        ),
    };
    let stats = [
        session_label,
        format!("{} messages", locale_number(data.total_messages)),
        format!(
            "{}h",
            javascript_number_to_string(math_round(data.total_duration_hours))
        ),
        format!("{} commits", javascript_number_to_string(data.git_commits)),
    ]
    .join(" · ");

    // Build remote host info (internal audience)
    let mut remote_info = String::new();
    if INTERNAL_INFRASTRUCTURE_PORTED && internal {
        if let Some(remote_stats) = remote_stats
            .as_ref()
            .filter(|stats| stats.total_copied > 0.0)
        {
            let hs_names = remote_stats
                .hosts
                .iter()
                .filter(|host| host.session_count > 0.0)
                .map(|host| host.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            remote_info = format!(
                "\n_Collected {} new sessions from: {hs_names}_\n",
                javascript_number_to_string(remote_stats.total_copied)
            );
        } else if !collect_remote && has_remote_hosts {
            // Suggest using --homespaces if they have remote hosts but
            // didn't use the flag
            remote_info = format!(
                "\n_Tip: Run `/insights --homespaces` to include sessions from your {} running homespace(s)_\n",
                remote_hosts.len()
            );
        }
    }

    // Build markdown summary from insights
    let summary_text = match insights
        .get("at_a_glance")
        .filter(|value| js_to_boolean(value))
    {
        Some(at_a_glance) => {
            let part = |key: &str, label: &str, see: &str| match at_a_glance
                .get(key)
                .filter(|value| js_to_boolean(value))
            {
                Some(value) => format!("**{label}:** {} See _{see}_.", js_string(value)),
                None => String::new(),
            };
            format!(
                "## At a Glance\n\n{}\n\n{}\n\n{}\n\n{}",
                part(
                    "whats_working",
                    "What's working",
                    "Impressive Things You Did"
                ),
                part(
                    "whats_hindering",
                    "What's hindering you",
                    "Where Things Go Wrong"
                ),
                part("quick_wins", "Quick wins to try", "Features to Try"),
                part(
                    "ambitious_workflows",
                    "Ambitious workflows",
                    "On the Horizon"
                ),
            )
        }
        None => "_No insights generated_".to_string(),
    };

    let header = format!(
        "# Claude Code Insights\n\n{stats}\n{} to {}\n{remote_info}\n",
        data.date_range.start, data.date_range.end
    );

    let user_summary = format!(
        "{header}{summary_text}\n\nYour full shareable insights report is ready: {report_url}{upload_hint}"
    );

    // Return prompt for Claude to respond to
    Ok(vec![UserContent::Text(
        format!(
            r#"The user just ran /insights to generate a usage report analyzing their Claude Code sessions.

Here is the full insights data:
{}

Report URL: {report_url}
HTML file: {}
Facets directory: {}

Here is what the user sees:
{user_summary}

Now output the following message exactly:

<message>
Your shareable insights report is ready:
{report_url}{upload_hint}

Want to dig into any section or try one of the suggestions?
</message>"#,
            crate::utils::slow_operations::json_stringify(&Value::Object(insights), 2),
            html_path.display(),
            get_facets_dir().display()
        )
        .into(),
    )])
}

/// Maps to: CC `commands/insights.ts:3039-3046` `usageReport`, which
/// `commands.ts:188-202` registers through a lazy shim. Its prompt is
/// awaited work: the analysis runs minutes of model calls.
pub fn command() -> super::Command {
    use futures::FutureExt as _;
    super::Command::prompt(
        "insights",
        "Generate a report analyzing your Claude Code sessions",
    )
    .prompt_metadata("analyzing your sessions", 0)
    .prompt_executable_async(|args, _context| get_prompt_for_command(args).boxed())
}

/// Maps to: CC `:3184-3198` `isValidSessionFacets`.
fn is_valid_session_facets(obj: &Value) -> bool {
    let Value::Object(o) = obj else {
        return false;
    };
    let is_object = |key: &str| matches!(o.get(key), Some(Value::Object(_) | Value::Array(_)));
    matches!(o.get("underlying_goal"), Some(Value::String(_)))
        && matches!(o.get("outcome"), Some(Value::String(_)))
        && matches!(o.get("brief_summary"), Some(Value::String(_)))
        && is_object("goal_categories")
        && is_object("user_satisfaction_counts")
        && is_object("friction_counts")
}
