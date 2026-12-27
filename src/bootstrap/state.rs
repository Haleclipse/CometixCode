//! Process bootstrap state.
//! Maps to CC `bootstrap/state.ts`.

#[cfg(test)]
use crate::utils::test_env::TestStateLock;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};
use unicode_normalization::UnicodeNormalization;

/// Maps to: CC `bootstrap/state.ts` `ChannelEntry`.
///
/// `dev` is true for entries that came from
/// `--dangerously-load-development-channels`; official callers use the per-entry
/// flag rather than a session-wide bit when checking allowlist bypass behavior.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ChannelEntry {
    Plugin {
        name: String,
        marketplace: String,
        dev: bool,
    },
    Server {
        name: String,
        dev: bool,
    },
}

impl ChannelEntry {
    pub fn plugin(name: impl Into<String>, marketplace: impl Into<String>, dev: bool) -> Self {
        Self::Plugin {
            name: name.into(),
            marketplace: marketplace.into(),
            dev,
        }
    }

    pub fn server(name: impl Into<String>, dev: bool) -> Self {
        Self::Server {
            name: name.into(),
            dev,
        }
    }

    pub fn is_dev(&self) -> bool {
        match self {
            Self::Plugin { dev, .. } | Self::Server { dev, .. } => *dev,
        }
    }
}

static FLAG_SETTINGS_PATH: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:120,346` `STATE.lastClassifierRequests`.
static LAST_CLASSIFIER_REQUESTS: LazyLock<RwLock<Option<Vec<serde_json::Value>>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:123,347` `STATE.cachedClaudeMdContent`.
static CACHED_CLAUDE_MD_CONTENT: LazyLock<RwLock<Option<String>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:197,388` `STATE.mainThreadAgentType`.
static MAIN_THREAD_AGENT_TYPE: LazyLock<RwLock<Option<String>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:198,389` `STATE.isRemoteMode`.
/// Remote startup's setter caller is not yet ported; never infer it from env.
static IS_REMOTE_MODE: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));

/// Maps to: CC `bootstrap/state.ts:1623-1625` `getMainThreadAgentType`: the
/// `--agent` (or settings `agent`) type of the main thread, or the resumed
/// session's. Hooks fall back to it when no agent type is passed.
pub fn get_main_thread_agent_type() -> Option<String> {
    MAIN_THREAD_AGENT_TYPE
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1627-1629` `setMainThreadAgentType`.
pub fn set_main_thread_agent_type(agent_type: Option<String>) {
    *MAIN_THREAD_AGENT_TYPE
        .write()
        .unwrap_or_else(|p| p.into_inner()) = agent_type;
}

/// Maps to: CC `bootstrap/state.ts:1631-1633` `getIsRemoteMode`.
pub fn get_is_remote_mode() -> bool {
    *IS_REMOTE_MODE.read().unwrap_or_else(|p| p.into_inner())
}

/// Maps to: CC `bootstrap/state.ts:1635-1637` `setIsRemoteMode`.
pub fn set_is_remote_mode(value: bool) {
    *IS_REMOTE_MODE.write().unwrap_or_else(|p| p.into_inner()) = value;
}

/// Maps to: CC `bootstrap/state.ts:163`, `:373`
/// `STATE.lspRecommendationShownThisSession`: one LSP plugin recommendation a
/// session.
static LSP_RECOMMENDATION_SHOWN_THIS_SESSION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Maps to: CC `bootstrap/state.ts:1402-1404` `hasShownLspRecommendationThisSession`.
pub fn has_shown_lsp_recommendation_this_session() -> bool {
    LSP_RECOMMENDATION_SHOWN_THIS_SESSION.load(std::sync::atomic::Ordering::Acquire)
}

/// Maps to: CC `bootstrap/state.ts:1406-1408` `setLspRecommendationShownThisSession`.
pub fn set_lsp_recommendation_shown_this_session(value: bool) {
    LSP_RECOMMENDATION_SHOWN_THIS_SESSION.store(value, std::sync::atomic::Ordering::Release);
}

/// Maps to: CC `bootstrap/state.ts:1199-1201` `setLastClassifierRequests`.
pub fn set_last_classifier_requests(requests: Option<Vec<serde_json::Value>>) {
    *LAST_CLASSIFIER_REQUESTS
        .write()
        .unwrap_or_else(|p| p.into_inner()) = requests;
}

/// Maps to: CC `bootstrap/state.ts:1203-1205` `getLastClassifierRequests`.
pub fn get_last_classifier_requests() -> Option<Vec<serde_json::Value>> {
    LAST_CLASSIFIER_REQUESTS
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1207-1209` `setCachedClaudeMdContent`.
pub fn set_cached_claude_md_content(content: Option<String>) {
    *CACHED_CLAUDE_MD_CONTENT
        .write()
        .unwrap_or_else(|p| p.into_inner()) = content;
}

/// Maps to: CC `bootstrap/state.ts:1211-1213` `getCachedClaudeMdContent`.
pub fn get_cached_claude_md_content() -> Option<String> {
    CACHED_CLAUDE_MD_CONTENT
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}
static FLAG_SETTINGS_INLINE: LazyLock<RwLock<Option<serde_json::Value>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:1150-1156` `STATE.sessionIngressToken`.
/// Outer `None` is JavaScript `undefined`; inner `None` is cached `null`.
static SESSION_INGRESS_TOKEN: LazyLock<RwLock<Option<Option<String>>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:1158-1164` `STATE.oauthTokenFromFd`.
/// Outer `None` is JavaScript `undefined`; inner `None` is cached `null`.
static OAUTH_TOKEN_FROM_FD: LazyLock<RwLock<Option<Option<String>>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:1166-1172` `STATE.apiKeyFromFd`.
static API_KEY_FROM_FD: LazyLock<RwLock<Option<Option<String>>>> =
    LazyLock::new(|| RwLock::new(None));
static CLI_AGENTS_JSON: LazyLock<RwLock<Option<serde_json::Value>>> =
    LazyLock::new(|| RwLock::new(None));
static INLINE_PLUGINS: LazyLock<RwLock<Vec<PathBuf>>> = LazyLock::new(|| RwLock::new(Vec::new()));
/// Maps to: CC `bootstrap/state.ts` `chromeFlagOverride`.
static CHROME_FLAG_OVERRIDE: LazyLock<RwLock<Option<bool>>> = LazyLock::new(|| RwLock::new(None));
static USE_COWORK_PLUGINS: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts:133,357` `sessionBypassPermissionsMode`.
static SESSION_BYPASS_PERMISSIONS_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static ADDITIONAL_DIRECTORIES_FOR_CLAUDE_MD: LazyLock<RwLock<Vec<PathBuf>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));
/// Maps to CC `STATE.allowedSettingSources`; policy/flag are added by the
/// settings owner and therefore are not stored in this user-selectable list.
static ALLOWED_SETTING_SOURCES: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| {
    RwLock::new(vec![
        "userSettings".to_string(),
        "projectSettings".to_string(),
        "localSettings".to_string(),
    ])
});
static ALLOWED_CHANNELS: LazyLock<RwLock<Vec<ChannelEntry>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));
static AGENT_COLOR_MAP: LazyLock<
    RwLock<HashMap<String, crate::tools::agent_tool::agent_color_manager::AgentColorName>>,
> = LazyLock::new(|| RwLock::new(HashMap::new()));
static HAS_DEV_CHANNELS: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts:221` `STATE.promptCache1hAllowlist`, `null`
/// at `:410`. CC's `promptCache1hEligible` (`:225`, `:412`, `:1700-1706`) is
/// not ported: nothing here reads it (see
/// `services::api::claude::should_1h_cache_ttl`).
static PROMPT_CACHE_1H_ALLOWLIST: LazyLock<RwLock<Option<Vec<String>>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:79` `STATE.userMsgOptIn`, `false` at
/// `:304`.
///
/// CC's opt-in actions live in `main.tsx` (`--brief`, `defaultView: 'chat'`,
/// `/brief`, `--tools`, `CLAUDE_CODE_BRIEF`) and set it through
/// `setUserMsgOptIn`; `CLAUDE_CODE_BRIEF` reaches it only through
/// `maybeActivateBrief` (`main.rs#maybe_activate_brief`).
static USER_MSG_OPT_IN: RwLock<bool> = RwLock::new(false);
/// Maps to: CC `bootstrap/state.ts:82` `STATE.questionPreviewFormat`.
///
/// CC seeds this in `main.tsx:1153-1165`, right after the client type: the
/// env override wins, otherwise every non-`sdk-`/desktop/CCR client type gets
/// `markdown`. The production computation is at the same point
/// ([`crate::main::initialize_is_interactive`]). DEVIATION(TEST-DEFAULT): the
/// seed below is what a unit test, which never calls it, reads — the `cli`
/// client's value.
static QUESTION_PREVIEW_FORMAT: LazyLock<RwLock<Option<QuestionPreviewFormat>>> =
    LazyLock::new(|| {
        RwLock::new(
            match crate::utils::process_env::var("CLAUDE_CODE_QUESTION_PREVIEW_FORMAT")
                .unwrap_or_default()
                .as_str()
            {
                "html" => Some(QuestionPreviewFormat::Html),
                _ => Some(QuestionPreviewFormat::Markdown),
            },
        )
    });
/// Maps to: CC `bootstrap/state.ts` `registeredHooks` — the
/// `RegisteredHookMatcher[]` channel (plugin command hooks and SDK callback
/// hooks share it).
static REGISTERED_HOOKS: LazyLock<RwLock<Option<crate::schemas::hooks::RegisteredHooks>>> =
    LazyLock::new(|| RwLock::new(None));
static SESSION_ID: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new(uuid::Uuid::new_v4().to_string()));
/// Maps to: CC `bootstrap/state.ts` `sessionProjectDir`.
static SESSION_PROJECT_DIR: LazyLock<RwLock<Option<PathBuf>>> = LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts` `parentSessionId`.
static PARENT_SESSION_ID: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));
static SESSION_CREATED_TEAMS: LazyLock<RwLock<HashSet<String>>> =
    LazyLock::new(|| RwLock::new(HashSet::new()));
/// Maps to CC `bootstrap/state.ts:300` `isInteractive`.
///
/// DEVIATION(TEST-DEFAULT): CC seeds `false` and `main.tsx:1119-1120`
/// immediately overwrites it, so nothing in a CC process reads the seed except
/// code that runs before `main()`. The production computation lives at the same
/// point here ([`crate::main::initialize_is_interactive`], called from
/// `entrypoints/cli.rs#run` before argv is parsed), so the seed is likewise
/// unobservable in a real run — but a unit test never calls it, and the port's
/// tests overwhelmingly assert the interactive branch. Seeding `true` keeps
/// that the default a test opts OUT of rather than one every interactive test
/// must opt in to.
static IS_INTERACTIVE: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(true));
/// Maps to CC `bootstrap/state.ts` `STATE.kairosActive`.
static KAIROS_ACTIVE: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts:78,303` `sdkAgentProgressSummariesEnabled`.
static SDK_AGENT_PROGRESS_SUMMARIES_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Maps to: CC bootstrap/state.ts:792-824 scroll drain debounce and poll.
const SCROLL_DRAIN_IDLE_MS: u64 = 150;
static SCROLL_DRAIN_TIMER: LazyLock<std::sync::Mutex<Option<std::time::Instant>>> =
    LazyLock::new(|| std::sync::Mutex::new(None));
/// Maps to: CC bootstrap/state.ts#markScrollActivity. Native monotonic deadline
/// carries the resettable unref timer without keeping the process alive.
pub fn mark_scroll_activity() {
    *SCROLL_DRAIN_TIMER.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(std::time::Instant::now() + std::time::Duration::from_millis(SCROLL_DRAIN_IDLE_MS));
}
/// Maps to: CC bootstrap/state.ts#getIsScrollDraining.
pub fn get_is_scroll_draining() -> bool {
    let mut timer = SCROLL_DRAIN_TIMER.lock().unwrap_or_else(|e| e.into_inner());
    if timer.is_some_and(|deadline| std::time::Instant::now() < deadline) {
        true
    } else {
        *timer = None;
        false
    }
}
/// Maps to: CC bootstrap/state.ts#waitForScrollIdle.
pub async fn wait_for_scroll_idle() {
    while get_is_scroll_draining() {
        tokio::time::sleep(std::time::Duration::from_millis(SCROLL_DRAIN_IDLE_MS)).await;
    }
}

/// Maps to: CC `bootstrap/state.ts:260-276` — `getInitialState()`'s
/// `resolvedCwd`, the one value `originalCwd`, `projectRoot` and `cwd` all
/// start from (`:278-279`, `:295`).
///
/// CC evaluates it once, when the module loads (`:429`). The three Rust slots
/// are separate lazies, so each is seeded from this single evaluation rather
/// than resolving the process cwd again. `entrypoints/cli.rs`
/// (`evaluate_import_time_constants`) forces it at startup, in place of the
/// module load; everything else reads the slots through their getters.
///
/// The realpath is Node's `fs.realpathSync` called directly, not through
/// `getFsImplementation()`; `NodeFsOperations` carries it (Node spelling, no
/// Windows `\\?\` prefix). `process.cwd()` sits outside CC's `try`, so a
/// process whose cwd cannot be read fails while loading this module: the
/// panic below is that throw.
pub(crate) static RESOLVED_CWD: LazyLock<PathBuf> = LazyLock::new(|| {
    use crate::utils::fs_operations::FsOperations as _;
    #[cfg(test)]
    use crate::utils::process_env::JsTruthy as _;

    // The first Node `process.cwd()` call, which later calls fall back to once
    // the directory is gone (`fs_operations::path::process_cwd`).
    let process_cwd = || {
        crate::utils::fs_operations::path::process_cwd().unwrap_or_else(|error| {
            panic!("bootstrap state: process.cwd() failed while loading the module: {error}")
        })
    };
    // Harness pin, test builds only: `projectSettings` roots at this value
    // (`${cwd}/.claude/settings.json`), and it is process state no
    // recipe-scoped env can otherwise reach. `just _prep` builds a fresh
    // per-run config home under `target/test-home` and a per-run copy of
    // `tests/fixtures/isolated-project` under the system temp directory,
    // serializes the copy's canonical trust JSON, and points this value at
    // the copy instead of whatever repository the tests happen to run in
    // (outside the home directory, so memory discovery walking its ancestors
    // finds no host `CLAUDE.md`). `IsolatedProjectSettings` remains the
    // per-test override. This is environment injection, not a behavior fork: the value
    // only changes where the cwd APPEARS to be, exactly like
    // CLAUDE_CONFIG_DIR, and it seeds all three slots as the real cwd would.
    #[cfg(test)]
    let raw_cwd = crate::utils::process_env::var("COMETIX_TEST_PROJECT_DIR")
        .truthy()
        .map(PathBuf::from)
        .unwrap_or_else(process_cwd);
    #[cfg(not(test))]
    let raw_cwd = process_cwd();
    // CC `:270-275`: realpath then NFC; a failed realpath (File Provider EPERM
    // on CloudStorage mounts) keeps the raw cwd, still NFC-normalized.
    let resolved = crate::utils::fs_operations::NodeFsOperations
        .realpath_sync(&raw_cwd)
        .unwrap_or(raw_cwd);
    PathBuf::from(resolved.to_string_lossy().nfc().collect::<String>())
});

/// Maps to: CC `bootstrap/state.ts:46,278` `STATE.originalCwd`.
static ORIGINAL_CWD: LazyLock<RwLock<PathBuf>> =
    LazyLock::new(|| RwLock::new(RESOLVED_CWD.clone()));

/// Maps to: CC `bootstrap/state.ts:47-50,279` `STATE.projectRoot`.
static PROJECT_ROOT: LazyLock<RwLock<PathBuf>> =
    LazyLock::new(|| RwLock::new(RESOLVED_CWD.clone()));

/// Maps to: CC `bootstrap/state.ts:66,295` `STATE.cwd`.
static CWD_STATE: LazyLock<RwLock<PathBuf>> = LazyLock::new(|| RwLock::new(RESOLVED_CWD.clone()));
/// Maps to: CC `bootstrap/state.ts:68,297,838-850` `mainLoopModelOverride`.
///
/// The outer option is JavaScript `undefined`; the inner option is the
/// source's explicit `null` model setting.
static MAIN_LOOP_MODEL_OVERRIDE: LazyLock<RwLock<Option<Option<String>>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts:69,298,842-844,852-854` `initialMainLoopModel`
/// — the user-specified model setting captured once at launch
/// (`main.tsx:3068`) and read back by `modelOptions.ts:490`, so a model pinned
/// at startup still appears in the picker after `/model` clears it.
///
/// A single option, unlike `MAIN_LOOP_MODEL_OVERRIDE`: the source types this
/// field `ModelSetting` (two states, `null` = unset), not
/// `ModelSetting | undefined`.
static INITIAL_MAIN_LOOP_MODEL: LazyLock<RwLock<Option<String>>> =
    LazyLock::new(|| RwLock::new(None));
/// Maps to: CC `bootstrap/state.ts` `sessionTrustAccepted`.
static SESSION_TRUST_ACCEPTED: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts` `sessionPersistenceDisabled`.
static SESSION_PERSISTENCE_DISABLED: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts` `hasExitedPlanMode`.
static HAS_EXITED_PLAN_MODE: LazyLock<RwLock<bool>> = LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts` `needsPlanModeExitAttachment`.
static NEEDS_PLAN_MODE_EXIT_ATTACHMENT: LazyLock<RwLock<bool>> =
    LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts` `needsAutoModeExitAttachment`.
static NEEDS_AUTO_MODE_EXIT_ATTACHMENT: LazyLock<RwLock<bool>> =
    LazyLock::new(|| RwLock::new(false));
/// Maps to: CC `bootstrap/state.ts:1639-1654` `systemPromptSectionCache`.
/// The outer `Option` returned by the accessor distinguishes an uncached
/// section from a cached section whose computed value is `null`/`None`.
static SYSTEM_PROMPT_SECTION_CACHE: LazyLock<RwLock<HashMap<String, Option<String>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// Maps to: CC `bootstrap/state.ts:205` `lastEmittedDate`.
static LAST_EMITTED_DATE: LazyLock<RwLock<Option<String>>> = LazyLock::new(|| RwLock::new(None));
/// Maps to CC `bootstrap/state.ts:1501-1563` invoked-skill preservation state.
static INVOKED_SKILLS: LazyLock<RwLock<Vec<(String, InvokedSkillInfo)>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));
#[cfg(test)]
pub static TEST_INVOKED_SKILLS_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokedSkillInfo {
    pub skill_name: String,
    pub skill_path: String,
    pub content: String,
    pub invoked_at_ms: i64,
    pub agent_id: Option<String>,
}

/// Maps to: CC `bootstrap/state.ts:1641-1643`
/// `getSystemPromptSectionCache()` lookup semantics.
pub fn get_system_prompt_section_cache_entry(name: &str) -> Option<Option<String>> {
    SYSTEM_PROMPT_SECTION_CACHE
        .read()
        .ok()
        .and_then(|cache| cache.get(name).cloned())
}

/// Maps to: CC `bootstrap/state.ts:1645-1650`
/// `setSystemPromptSectionCacheEntry(...)`.
pub fn set_system_prompt_section_cache_entry(name: impl Into<String>, value: Option<String>) {
    if let Ok(mut cache) = SYSTEM_PROMPT_SECTION_CACHE.write() {
        cache.insert(name.into(), value);
    }
}

/// Maps to: CC `bootstrap/state.ts:838-840#getMainLoopModelOverride`.
pub fn get_main_loop_model_override() -> Option<Option<String>> {
    MAIN_LOOP_MODEL_OVERRIDE
        .read()
        .map(|model| model.clone())
        .unwrap_or(None)
}

/// Maps to: CC `bootstrap/state.ts:842-844#getInitialMainLoopModel`.
pub fn get_initial_main_loop_model() -> Option<String> {
    INITIAL_MAIN_LOOP_MODEL
        .read()
        .map(|model| model.clone())
        .unwrap_or(None)
}

/// Maps to: CC `bootstrap/state.ts:846-850#setMainLoopModelOverride`.
pub fn set_main_loop_model_override(model: Option<Option<String>>) {
    if let Ok(mut current) = MAIN_LOOP_MODEL_OVERRIDE.write() {
        *current = model;
    }
}

/// Maps to: CC `bootstrap/state.ts:852-854#setInitialMainLoopModel`.
pub fn set_initial_main_loop_model(model: Option<String>) {
    if let Ok(mut current) = INITIAL_MAIN_LOOP_MODEL.write() {
        *current = model;
    }
}

/// Maps to: CC `bootstrap/state.ts:1652-1654`
/// `clearSystemPromptSectionState()`.
pub fn clear_system_prompt_section_state() {
    if let Ok(mut cache) = SYSTEM_PROMPT_SECTION_CACHE.write() {
        cache.clear();
    }
}

#[cfg(test)]
pub(crate) fn system_prompt_section_cache_len_for_test() -> usize {
    SYSTEM_PROMPT_SECTION_CACHE
        .read()
        .map(|cache| cache.len())
        .unwrap_or(0)
}

/// Maps to CC `bootstrap/state.ts:1510-1523` `addInvokedSkill(...)`.
pub fn add_invoked_skill(
    skill_name: impl Into<String>,
    skill_path: impl Into<String>,
    content: impl Into<String>,
    agent_id: Option<&str>,
) {
    let skill_name = skill_name.into();
    let normalized_agent = agent_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let key = format!("{}:{skill_name}", normalized_agent.as_deref().unwrap_or(""));
    if let Ok(mut skills) = INVOKED_SKILLS.write() {
        let info = InvokedSkillInfo {
            skill_name,
            skill_path: skill_path.into(),
            content: content.into(),
            invoked_at_ms: chrono::Utc::now().timestamp_millis(),
            agent_id: normalized_agent,
        };
        if let Some((_, existing)) = skills
            .iter_mut()
            .find(|(existing_key, _)| existing_key == &key)
        {
            *existing = info;
        } else {
            skills.push((key, info));
        }
    }
}

/// Maps to CC `bootstrap/state.ts:1530-1541`
/// `getInvokedSkillsForAgent(...)`.
pub fn get_invoked_skills_for_agent(agent_id: Option<&str>) -> Vec<InvokedSkillInfo> {
    let normalized_agent = agent_id.map(str::trim).filter(|value| !value.is_empty());
    INVOKED_SKILLS
        .read()
        .map(|skills| {
            skills
                .iter()
                .map(|(_, skill)| skill)
                .filter(|skill| skill.agent_id.as_deref() == normalized_agent)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Maps to CC `bootstrap/state.ts:1543-1555` `clearInvokedSkills(...)`.
pub fn clear_invoked_skills(preserved_agent_ids: Option<&HashSet<String>>) {
    if let Ok(mut skills) = INVOKED_SKILLS.write() {
        let Some(preserved) = preserved_agent_ids.filter(|ids| !ids.is_empty()) else {
            skills.clear();
            return;
        };
        skills.retain(|(_, skill)| {
            skill
                .agent_id
                .as_ref()
                .is_some_and(|agent_id| preserved.contains(agent_id))
        });
    }
}

/// Maps to CC `bootstrap/state.ts:1557-1563`
/// `clearInvokedSkillsForAgent(...)`.
pub fn clear_invoked_skills_for_agent(agent_id: &str) {
    if let Ok(mut skills) = INVOKED_SKILLS.write() {
        skills.retain(|(_, skill)| skill.agent_id.as_deref() != Some(agent_id));
    }
}

/// Return the active `--settings` path, if one was provided.
///
/// Maps to: CC `bootstrap/state.ts:getFlagSettingsPath`.
pub fn get_flag_settings_path() -> Option<PathBuf> {
    FLAG_SETTINGS_PATH.read().ok().and_then(|path| path.clone())
}

/// Set the active `--settings` path for this process.
///
/// Maps to: CC `bootstrap/state.ts:setFlagSettingsPath`.
/// Every setter that changes what `settings.ts` merges MUST invalidate the
/// settings cache: `get_settings_with_errors` memoizes the merged result for
/// the session, so a new flag source or a new allow-list would otherwise be
/// invisible to every later read. CC never hits this because its flag settings
/// and source allow-list are fixed by CLI parsing before the first read; the
/// Rust setters are reachable at any time (tests drive them directly), so the
/// invalidation has to be explicit here.
pub fn set_flag_settings_path(path: Option<PathBuf>) {
    if let Ok(mut slot) = FLAG_SETTINGS_PATH.write() {
        *slot = path;
    }
    crate::utils::settings::settings_cache::reset_settings_cache();
}

/// Return SDK-provided inline flag settings, if present.
///
/// Maps to: CC `bootstrap/state.ts:getFlagSettingsInline`.
pub fn get_flag_settings_inline() -> Option<serde_json::Value> {
    FLAG_SETTINGS_INLINE
        .read()
        .ok()
        .and_then(|settings| settings.clone())
}

/// Set SDK-provided inline flag settings for this process.
///
/// Maps to: CC `bootstrap/state.ts:setFlagSettingsInline`.
pub fn set_flag_settings_inline(settings: Option<serde_json::Value>) {
    if let Ok(mut slot) = FLAG_SETTINGS_INLINE.write() {
        *slot = settings;
    }
    // See `set_flag_settings_path`: changing a settings SOURCE invalidates the
    // merged-settings cache.
    crate::utils::settings::settings_cache::reset_settings_cache();
}

/// Maps to: CC `bootstrap/state.ts:1150-1152` `getSessionIngressToken`.
pub fn get_session_ingress_token() -> Option<Option<String>> {
    SESSION_INGRESS_TOKEN
        .read()
        .expect("session ingress token lock poisoned")
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1154-1156` `setSessionIngressToken`.
pub fn set_session_ingress_token(token: Option<String>) {
    *SESSION_INGRESS_TOKEN
        .write()
        .expect("session ingress token lock poisoned") = Some(token);
}

/// Maps to: CC `bootstrap/state.ts:1158-1160` `getOauthTokenFromFd`.
pub fn get_oauth_token_from_fd() -> Option<Option<String>> {
    OAUTH_TOKEN_FROM_FD
        .read()
        .expect("OAuth FD token lock poisoned")
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1162-1164` `setOauthTokenFromFd`.
pub fn set_oauth_token_from_fd(token: Option<String>) {
    *OAUTH_TOKEN_FROM_FD
        .write()
        .expect("OAuth FD token lock poisoned") = Some(token);
}

/// Maps to: CC `bootstrap/state.ts:1166-1168` `getApiKeyFromFd`.
pub fn get_api_key_from_fd() -> Option<Option<String>> {
    API_KEY_FROM_FD
        .read()
        .expect("API-key FD lock poisoned")
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1170-1172` `setApiKeyFromFd`.
pub fn set_api_key_from_fd(key: Option<String>) {
    *API_KEY_FROM_FD.write().expect("API-key FD lock poisoned") = Some(key);
}

/// Maps to: CC `bootstrap/state.ts:919-930` `resetStateForTests` for the
/// auth-file-descriptor fields owned by this Rust state projection.
#[cfg(test)]
pub(crate) fn reset_auth_file_descriptor_caches_for_testing() {
    *SESSION_INGRESS_TOKEN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *OAUTH_TOKEN_FROM_FD
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *API_KEY_FROM_FD
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Return CLI-provided `--agents` JSON, if present.
///
/// Maps to: CC `main.tsx` `agentsJson = options.agents` and subsequent
/// `parseAgentsFromJson(parsedAgents, 'flagSettings')` merge.
pub fn get_cli_agents_json() -> Option<serde_json::Value> {
    CLI_AGENTS_JSON
        .read()
        .ok()
        .and_then(|agents| agents.clone())
}

/// Set parsed CLI-provided `--agents` JSON for this process.
///
/// Maps to: CC `main.tsx` parsed `agentsJson` handoff into startup agent definitions.
pub fn set_cli_agents_json(agents: Option<serde_json::Value>) {
    if let Ok(mut slot) = CLI_AGENTS_JSON.write() {
        *slot = agents;
    }
}

/// Return session-only plugin directories from `--plugin-dir`.
///
/// Maps to: CC `utils/plugins/pluginLoader.ts#setInlinePlugins/getInlinePlugins`
/// as populated by `main.tsx` pre-action parsing.
pub fn get_inline_plugins() -> Vec<PathBuf> {
    INLINE_PLUGINS
        .read()
        .map(|plugins| plugins.clone())
        .unwrap_or_default()
}

/// Set session-only plugin directories from `--plugin-dir`.
///
/// Maps to: CC `main.tsx` `setInlinePlugins(pluginDir)`.
pub fn set_inline_plugins(plugins: Vec<PathBuf>) {
    if let Ok(mut slot) = INLINE_PLUGINS.write() {
        *slot = plugins;
    }
}

/// Maps to: CC `bootstrap/state.ts:1247-1249` `setChromeFlagOverride`: the
/// explicit `--chrome` / `--no-chrome`, for teammates to inherit.
pub fn set_chrome_flag_override(value: Option<bool>) {
    if let Ok(mut slot) = CHROME_FLAG_OVERRIDE.write() {
        *slot = value;
    }
}

/// Maps to: CC `bootstrap/state.ts:1251-1253` `getChromeFlagOverride`.
pub fn get_chrome_flag_override() -> Option<bool> {
    CHROME_FLAG_OVERRIDE
        .read()
        .map(|slot| *slot)
        .unwrap_or(None)
}

/// Return whether this session should use `cowork_plugins`.
///
/// Maps to: CC `bootstrap/state.ts#getUseCoworkPlugins`.
pub fn get_use_cowork_plugins() -> bool {
    USE_COWORK_PLUGINS
        .read()
        .map(|value| *value)
        .unwrap_or(false)
}

/// Set whether this session should use `cowork_plugins`.
///
/// Maps to: CC `bootstrap/state.ts:1254-1257` `setUseCoworkPlugins`, which
/// also drops the settings cache: cowork mode moves the user settings file to
/// `cowork_settings.json` (`settings.ts:264-272`).
pub fn set_use_cowork_plugins(value: bool) {
    if let Ok(mut slot) = USE_COWORK_PLUGINS.write() {
        *slot = value;
    }
    crate::utils::settings::settings_cache::reset_settings_cache();
}

/// Maps to: CC `bootstrap/state.ts:1264-1266`
/// `setSessionBypassPermissionsMode`: whether the launch's CLI permission
/// mode is `bypassPermissions`.
pub fn set_session_bypass_permissions_mode(enabled: bool) {
    SESSION_BYPASS_PERMISSIONS_MODE.store(enabled, std::sync::atomic::Ordering::SeqCst);
}

/// Maps to: CC `bootstrap/state.ts:1268-1270`
/// `getSessionBypassPermissionsMode`.
pub fn get_session_bypass_permissions_mode() -> bool {
    SESSION_BYPASS_PERMISSIONS_MODE.load(std::sync::atomic::Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// Session cost, duration and usage totals: CC `State` (`:51-67`), which
// `cost-tracker.ts` re-exports (`:49-69`).
// ---------------------------------------------------------------------------

/// The cost fields of CC's single `STATE` object, behind one lock so each CC
/// function reads or writes them in one step, as it does on CC's one thread.
pub(crate) struct CostState {
    total_cost_usd: f64,
    total_api_duration: u64,
    total_api_duration_without_retries: u64,
    total_tool_duration: u64,
    /// CC `startTime: Date.now()` in the initial state (`:290`), taken when
    /// the module first loads; `entrypoints::cli::run` forces [`COST_STATE`]
    /// at process entry. Wall-clock time, as `Date.now()` is: a restore moves
    /// it back by the last session's duration, which may be longer than this
    /// process has run.
    start_time: std::time::SystemTime,
    total_lines_added: u64,
    total_lines_removed: u64,
    has_unknown_model_cost: bool,
    /// CC `modelUsage: { [modelName: string]: ModelUsage }`: an object, so
    /// its keys keep insertion order.
    model_usage: indexmap::IndexMap<String, crate::entrypoints::sdk::core_schemas::ModelUsage>,
}

pub(crate) static COST_STATE: LazyLock<RwLock<CostState>> = LazyLock::new(|| {
    RwLock::new(CostState {
        total_cost_usd: 0.0,
        total_api_duration: 0,
        total_api_duration_without_retries: 0,
        total_tool_duration: 0,
        start_time: std::time::SystemTime::now(),
        total_lines_added: 0,
        total_lines_removed: 0,
        has_unknown_model_cost: false,
        model_usage: indexmap::IndexMap::new(),
    })
});

/// CC `sdkBetas: string[] | undefined` (`:195`). Its writer, `main.tsx:3764`
/// (`--betas` through `filterAllowedSdkBetas`), is not ported yet.
static SDK_BETAS: LazyLock<RwLock<Option<Vec<String>>>> = LazyLock::new(|| RwLock::new(None));

fn read_cost_state<T>(read: impl FnOnce(&CostState) -> T) -> T {
    read(
        &COST_STATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

fn write_cost_state<T>(write: impl FnOnce(&mut CostState) -> T) -> T {
    write(
        &mut COST_STATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

impl CostState {
    /// `getUsageForModel` on the state already held.
    pub(crate) fn usage_for_model(
        &self,
        model: &str,
    ) -> Option<&crate::entrypoints::sdk::core_schemas::ModelUsage> {
        self.model_usage.get(model)
    }

    /// `addToTotalCostState` on the state already held.
    pub(crate) fn add_to_total_cost_state(
        &mut self,
        cost: f64,
        model_usage: crate::entrypoints::sdk::core_schemas::ModelUsage,
        model: &str,
    ) {
        self.model_usage.insert(model.to_string(), model_usage);
        self.total_cost_usd += cost;
    }
}

/// One write over the cost state, for `addToTotalSessionCost`: CC reads a
/// model's usage, adds to it and stores it (`cost-tracker.ts:255-284`)
/// without yielding to the event loop, so nothing lands in between; the Rust
/// callers run on several query threads at once.
///
/// The closure runs under the write lock, which is not reentrant: it must not
/// call the cost getters (or anything that reads them) or the config, which a
/// cost save reads the totals under.
pub(crate) fn update_cost_state<T>(update: impl FnOnce(&mut CostState) -> T) -> T {
    write_cost_state(update)
}

/// Maps to: CC `bootstrap/state.ts:543-549` `addToTotalDurationState`.
pub fn add_to_total_duration_state(duration: u64, duration_without_retries: u64) {
    write_cost_state(|state| {
        state.total_api_duration = state.total_api_duration.saturating_add(duration);
        state.total_api_duration_without_retries = state
            .total_api_duration_without_retries
            .saturating_add(duration_without_retries);
    });
}

/// Maps to: CC `bootstrap/state.ts:557-564` `addToTotalCostState`.
pub fn add_to_total_cost_state(
    cost: f64,
    model_usage: crate::entrypoints::sdk::core_schemas::ModelUsage,
    model: &str,
) {
    write_cost_state(|state| state.add_to_total_cost_state(cost, model_usage, model));
}

/// Maps to: CC `bootstrap/state.ts:566-568` `getTotalCostUSD`.
pub fn get_total_cost_usd() -> f64 {
    read_cost_state(|state| state.total_cost_usd)
}

/// Maps to: CC `bootstrap/state.ts:570-572` `getTotalAPIDuration`.
pub fn get_total_api_duration() -> u64 {
    read_cost_state(|state| state.total_api_duration)
}

/// Maps to: CC `bootstrap/state.ts:574-576` `getTotalDuration`. CC would go
/// negative if the clock moved back past `startTime`; this reads 0 then.
pub fn get_total_duration() -> u64 {
    std::time::SystemTime::now()
        .duration_since(read_cost_state(|state| state.start_time))
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Maps to: CC `bootstrap/state.ts:578-580` `getTotalAPIDurationWithoutRetries`.
pub fn get_total_api_duration_without_retries() -> u64 {
    read_cost_state(|state| state.total_api_duration_without_retries)
}

/// Maps to: CC `bootstrap/state.ts:582-584` `getTotalToolDuration`.
pub fn get_total_tool_duration() -> u64 {
    read_cost_state(|state| state.total_tool_duration)
}

/// Maps to: CC `bootstrap/state.ts:586-590` `addToToolDuration`, called
/// around each tool call (`toolExecution.ts:1224`, `:1591`). CC also counts
/// the turn's tool time and calls (`turnToolDurationMs`, `turnToolCount`),
/// which only the internal audience's API metrics message reads
/// (`REPL.tsx:3802-3803`); this port has neither yet.
pub fn add_to_tool_duration(duration: u64) {
    write_cost_state(|state| {
        state.total_tool_duration = state.total_tool_duration.saturating_add(duration);
    });
}

/// Maps to: CC `bootstrap/state.ts:691-694` `addToTotalLinesChanged`.
pub fn add_to_total_lines_changed(added: u64, removed: u64) {
    write_cost_state(|state| {
        state.total_lines_added = state.total_lines_added.saturating_add(added);
        state.total_lines_removed = state.total_lines_removed.saturating_add(removed);
    });
}

/// Maps to: CC `bootstrap/state.ts:696-698` `getTotalLinesAdded`.
pub fn get_total_lines_added() -> u64 {
    read_cost_state(|state| state.total_lines_added)
}

/// Maps to: CC `bootstrap/state.ts:700-702` `getTotalLinesRemoved`.
pub fn get_total_lines_removed() -> u64 {
    read_cost_state(|state| state.total_lines_removed)
}

/// `sumBy(Object.values(STATE.modelUsage), field)`.
fn sum_model_usage(
    field: impl Fn(&crate::entrypoints::sdk::core_schemas::ModelUsage) -> u64,
) -> u64 {
    read_cost_state(|state| state.model_usage.values().map(field).sum())
}

/// Maps to: CC `bootstrap/state.ts:704-706` `getTotalInputTokens`.
pub fn get_total_input_tokens() -> u64 {
    sum_model_usage(|usage| usage.input_tokens)
}

/// Maps to: CC `bootstrap/state.ts:708-710` `getTotalOutputTokens`.
pub fn get_total_output_tokens() -> u64 {
    sum_model_usage(|usage| usage.output_tokens)
}

/// Maps to: CC `bootstrap/state.ts:712-714` `getTotalCacheReadInputTokens`.
pub fn get_total_cache_read_input_tokens() -> u64 {
    sum_model_usage(|usage| usage.cache_read_input_tokens)
}

/// Maps to: CC `bootstrap/state.ts:716-718` `getTotalCacheCreationInputTokens`.
pub fn get_total_cache_creation_input_tokens() -> u64 {
    sum_model_usage(|usage| usage.cache_creation_input_tokens)
}

/// Maps to: CC `bootstrap/state.ts:720-722` `getTotalWebSearchRequests`.
pub fn get_total_web_search_requests() -> u64 {
    sum_model_usage(|usage| usage.web_search_requests)
}

/// Maps to: CC `bootstrap/state.ts:745-747` `setHasUnknownModelCost`.
pub fn set_has_unknown_model_cost() {
    write_cost_state(|state| state.has_unknown_model_cost = true);
}

/// Maps to: CC `bootstrap/state.ts:749-751` `hasUnknownModelCost`.
pub fn has_unknown_model_cost() -> bool {
    read_cost_state(|state| state.has_unknown_model_cost)
}

/// Maps to: CC `bootstrap/state.ts:826-828` `getModelUsage`.
pub fn get_model_usage()
-> indexmap::IndexMap<String, crate::entrypoints::sdk::core_schemas::ModelUsage> {
    read_cost_state(|state| state.model_usage.clone())
}

/// Maps to: CC `bootstrap/state.ts:830-832` `getUsageForModel`. A copy: CC
/// hands out the stored object, which `addToTotalModelUsage` mutates before
/// `addToTotalCostState` stores it again — that pair runs through
/// [`update_cost_state`].
pub fn get_usage_for_model(
    model: &str,
) -> Option<crate::entrypoints::sdk::core_schemas::ModelUsage> {
    read_cost_state(|state| state.usage_for_model(model).cloned())
}

/// Maps to: CC `bootstrap/state.ts:856-858` `getSdkBetas`.
pub fn get_sdk_betas() -> Option<Vec<String>> {
    SDK_BETAS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:860-862` `setSdkBetas`.
pub fn set_sdk_betas(betas: Option<Vec<String>>) {
    *SDK_BETAS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = betas;
}

/// Maps to: CC `bootstrap/state.ts:864-875` `resetCostState`. Its
/// `promptId = null` has no Rust state to clear yet.
pub fn reset_cost_state() {
    write_cost_state(|state| {
        state.total_cost_usd = 0.0;
        state.total_api_duration = 0;
        state.total_api_duration_without_retries = 0;
        state.total_tool_duration = 0;
        state.start_time = std::time::SystemTime::now();
        state.total_lines_added = 0;
        state.total_lines_removed = 0;
        state.has_unknown_model_cost = false;
        state.model_usage.clear();
    });
}

/// Maps to: CC `bootstrap/state.ts:881-899` `setCostStateForRestore`'s
/// parameter object (cost-tracker's `StoredCostState` passes as it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetCostStateForRestoreParams {
    pub total_cost_usd: f64,
    pub total_api_duration: u64,
    pub total_api_duration_without_retries: u64,
    pub total_tool_duration: u64,
    pub total_lines_added: u64,
    pub total_lines_removed: u64,
    pub last_duration: Option<u64>,
    pub model_usage:
        Option<indexmap::IndexMap<String, crate::entrypoints::sdk::core_schemas::ModelUsage>>,
}

/// Maps to: CC `bootstrap/state.ts:881-916` `setCostStateForRestore`.
pub fn set_cost_state_for_restore(params: SetCostStateForRestoreParams) {
    let SetCostStateForRestoreParams {
        total_cost_usd,
        total_api_duration,
        total_api_duration_without_retries,
        total_tool_duration,
        total_lines_added,
        total_lines_removed,
        last_duration,
        model_usage,
    } = params;
    write_cost_state(|state| {
        state.total_cost_usd = total_cost_usd;
        state.total_api_duration = total_api_duration;
        state.total_api_duration_without_retries = total_api_duration_without_retries;
        state.total_tool_duration = total_tool_duration;
        state.total_lines_added = total_lines_added;
        state.total_lines_removed = total_lines_removed;
        // Restore per-model usage breakdown.
        if let Some(model_usage) = model_usage {
            state.model_usage = model_usage;
        }
        // `if (lastDuration)`: wall duration accumulates across the resume.
        if let Some(last_duration) = last_duration.filter(|duration| *duration != 0) {
            state.start_time = std::time::SystemTime::now()
                .checked_sub(std::time::Duration::from_millis(last_duration))
                .unwrap_or(std::time::UNIX_EPOCH);
        }
    });
}

/// The wall duration's origin, for tests that check a restore moved it.
#[cfg(test)]
pub(crate) fn cost_start_time() -> std::time::SystemTime {
    read_cost_state(|state| state.start_time)
}

/// CC `lastApiCompletionTimestamp: number | null` (`:252`): `Date.now()` of
/// the last successful API call, for `tengu_api_success`'s
/// `timeSinceLastApiCallMs`.
static LAST_API_COMPLETION_TIMESTAMP: LazyLock<RwLock<Option<i64>>> =
    LazyLock::new(|| RwLock::new(None));

/// Maps to: CC `bootstrap/state.ts:761-763` `getLastApiCompletionTimestamp`.
pub fn get_last_api_completion_timestamp() -> Option<i64> {
    *LAST_API_COMPLETION_TIMESTAMP
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Maps to: CC `bootstrap/state.ts:765-767` `setLastApiCompletionTimestamp`.
pub fn set_last_api_completion_timestamp(timestamp: i64) {
    *LAST_API_COMPLETION_TIMESTAMP
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(timestamp);
}

/// CC `lastInteractionTime: number` (`:62`, `:291`): `Date.now()` of the last
/// input, or of the start of the session before any.
static LAST_INTERACTION_TIME: LazyLock<std::sync::atomic::AtomicU64> =
    LazyLock::new(|| std::sync::atomic::AtomicU64::new(crate::utils::task::framework::now_ms()));

/// CC `interactionTimeDirty` (`:665`).
static INTERACTION_TIME_DIRTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Maps to: CC `bootstrap/state.ts:653-673` `updateLastInteractionTime`: marks
/// that an interaction occurred. The clock is read at the next render
/// ([`flush_interaction_time`]), or now with `immediate`, for code that runs
/// after the render's flush: without it the timestamp stays stale until the
/// next render, which may never come while the user is idle.
pub fn update_last_interaction_time(immediate: bool) {
    if immediate {
        flush_interaction_time_inner();
    } else {
        INTERACTION_TIME_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Maps to: CC `bootstrap/state.ts:675-684` `flushInteractionTime`, called
/// before each render: an interaction recorded since the last one updates the
/// timestamp now.
pub fn flush_interaction_time() {
    if INTERACTION_TIME_DIRTY.load(std::sync::atomic::Ordering::SeqCst) {
        flush_interaction_time_inner();
    }
}

/// Maps to: CC `bootstrap/state.ts:686-689` `flushInteractionTime_inner`.
fn flush_interaction_time_inner() {
    LAST_INTERACTION_TIME.store(
        crate::utils::task::framework::now_ms(),
        std::sync::atomic::Ordering::SeqCst,
    );
    INTERACTION_TIME_DIRTY.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Maps to: CC `bootstrap/state.ts:783-785` `getLastInteractionTime`.
pub fn get_last_interaction_time() -> u64 {
    LAST_INTERACTION_TIME.load(std::sync::atomic::Ordering::SeqCst)
}

/// CC `thinkingClearLatched: boolean | null` (`:242`): set once an agentic
/// query finds the last API completion more than an hour old, so the thinking
/// context management keeps one turn from then on; `null` until then and
/// after [`clear_beta_header_latches`].
static THINKING_CLEAR_LATCHED: RwLock<Option<bool>> = RwLock::new(None);

/// Maps to: CC `bootstrap/state.ts:1732-1734` `getThinkingClearLatched`.
pub fn get_thinking_clear_latched() -> Option<bool> {
    *THINKING_CLEAR_LATCHED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Maps to: CC `bootstrap/state.ts:1736-1738` `setThinkingClearLatched`.
pub fn set_thinking_clear_latched(latched: bool) {
    *THINKING_CLEAR_LATCHED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(latched);
}

/// CC `fastModeHeaderLatched: boolean | null` (`:230-233`): set once fast
/// mode is first on for a query, so the fast-mode beta header goes on every
/// request of the session after it and a toggle does not change the cache
/// key; `null` until then and after [`clear_beta_header_latches`].
static FAST_MODE_HEADER_LATCHED: RwLock<Option<bool>> = RwLock::new(None);

/// Maps to: CC `bootstrap/state.ts:1716-1718` `getFastModeHeaderLatched`.
pub fn get_fast_mode_header_latched() -> Option<bool> {
    *FAST_MODE_HEADER_LATCHED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Maps to: CC `bootstrap/state.ts:1720-1722` `setFastModeHeaderLatched`.
pub fn set_fast_mode_header_latched(latched: bool) {
    *FAST_MODE_HEADER_LATCHED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(latched);
}

/// Maps to: CC `bootstrap/state.ts:1740-1749` `clearBetaHeaderLatches`, on
/// `/clear` and `/compact`, so a fresh conversation gets fresh header
/// evaluation. Of its four latches the thinking-clear and fast-mode ones are
/// ported; the afk-mode and cache-editing header latches have no state here
/// yet.
pub fn clear_beta_header_latches() {
    *FAST_MODE_HEADER_LATCHED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    *THINKING_CLEAR_LATCHED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// CC `pendingPostCompaction` (`:253-256`): set after a compaction, consumed
/// by `logAPISuccess` to tag the first API call after it.
static PENDING_POST_COMPACTION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Maps to: CC `bootstrap/state.ts:769-773` `markPostCompaction`.
pub fn mark_post_compaction() {
    PENDING_POST_COMPACTION.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Maps to: CC `bootstrap/state.ts:775-781` `consumePostCompaction`: true
/// once after a compaction, then false until the next.
pub fn consume_post_compaction() -> bool {
    PENDING_POST_COMPACTION.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Maps to: CC `bootstrap/state.ts:171-175` `teleportedSessionInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeleportedSessionInfo {
    pub is_teleported: bool,
    pub has_logged_first_message: bool,
    pub session_id: Option<String>,
}

static TELEPORTED_SESSION_INFO: LazyLock<RwLock<Option<TeleportedSessionInfo>>> =
    LazyLock::new(|| RwLock::new(None));

/// Maps to: CC `bootstrap/state.ts:1477-1485` `setTeleportedSessionInfo`. Its
/// callers (`main.tsx:4863`, `useTeleportResume.tsx:44`) belong to the
/// teleport flow, which is not ported.
pub fn set_teleported_session_info(session_id: Option<String>) {
    *TELEPORTED_SESSION_INFO
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(TeleportedSessionInfo {
        is_teleported: true,
        has_logged_first_message: false,
        session_id,
    });
}

/// Maps to: CC `bootstrap/state.ts:1487-1493` `getTeleportedSessionInfo`.
pub fn get_teleported_session_info() -> Option<TeleportedSessionInfo> {
    TELEPORTED_SESSION_INFO
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1495-1499` `markFirstTeleportMessageLogged`.
pub fn mark_first_teleport_message_logged() {
    if let Some(info) = TELEPORTED_SESSION_INFO
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        info.has_logged_first_message = true;
    }
}

/// Return the active session id.
///
/// Maps to: CC `bootstrap/state.ts:getSessionId`.
pub fn get_session_id() -> String {
    SESSION_ID
        .read()
        .map(|session_id| session_id.clone())
        .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string())
}

/// Switch the active session id.
///
/// Maps to: CC `bootstrap/state.ts:switchSession(...)` for the id-only state
/// used by filesystem prompt helpers. Transcript/project-dir switching remains
/// owned by the REPL resume flow.
pub fn set_session_id(session_id: impl Into<String>) {
    switch_session(session_id, None);
}

/// Atomically switch session identity and the directory containing its JSONL.
/// Maps to: CC `bootstrap/state.ts#switchSession`, which first drops the
/// outgoing session's plan-slug entry (`:472-475`): only the current
/// session's slug is read, by `getPlanSlug` and the transcript stamp.
pub fn switch_session(session_id: impl Into<String>, project_dir: Option<PathBuf>) {
    crate::utils::plans::clear_plan_slug(Some(&get_session_id()));
    if let (Ok(mut id), Ok(mut dir)) = (SESSION_ID.write(), SESSION_PROJECT_DIR.write()) {
        *id = session_id.into();
        *dir = project_dir;
    }
}

/// Maps to: CC `bootstrap/state.ts#getSessionProjectDir`.
pub fn get_session_project_dir() -> Option<PathBuf> {
    SESSION_PROJECT_DIR
        .read()
        .ok()
        .and_then(|project_dir| project_dir.clone())
}

/// Maps to: CC `bootstrap/state.ts#regenerateSessionId`.
///
/// Drops the outgoing session's plan-slug entry and optionally records the
/// previous id as `parentSessionId` for analytics lineage.
pub fn regenerate_session_id(set_current_as_parent: bool) -> String {
    let previous = get_session_id();
    if set_current_as_parent {
        if let Ok(mut slot) = PARENT_SESSION_ID.write() {
            *slot = Some(previous.clone());
        }
    }
    crate::utils::plans::clear_plan_slug(Some(&previous));
    let next = uuid::Uuid::new_v4().to_string();
    set_session_id(next.clone());
    // No environment side effect here: CC's CLAUDE_CODE_SESSION_ID env update
    // lives only in the /clear path (`commands/clear/conversation.ts:204-207`),
    // not in `bootstrap/state.ts#regenerateSessionId`. Other callers (e.g.
    // `cli/print.ts` session forking) regenerate without touching the env.
    next
}

/// Maps to: CC `bootstrap/state.ts#getParentSessionId`.
pub fn get_parent_session_id() -> Option<String> {
    PARENT_SESSION_ID.read().ok().and_then(|slot| slot.clone())
}

/// Return teams created during this process session.
///
/// Maps to: CC `bootstrap/state.ts#getSessionCreatedTeams`.
pub fn get_session_created_teams() -> HashSet<String> {
    SESSION_CREATED_TEAMS
        .read()
        .map(|teams| teams.clone())
        .unwrap_or_default()
}

/// Maps to: CC `getSessionCreatedTeams().add(teamName)`.
pub fn add_session_created_team(team_name: impl Into<String>) {
    if let Ok(mut teams) = SESSION_CREATED_TEAMS.write() {
        teams.insert(team_name.into());
    }
}

/// Maps to: CC `getSessionCreatedTeams().delete(teamName)`.
pub fn remove_session_created_team(team_name: &str) {
    if let Ok(mut teams) = SESSION_CREATED_TEAMS.write() {
        teams.remove(team_name);
    }
}

/// Maps to: CC `getSessionCreatedTeams().clear()` and `resetStateForTests()`.
pub fn clear_session_created_teams() {
    if let Ok(mut teams) = SESSION_CREATED_TEAMS.write() {
        teams.clear();
    }
}

/// Return whether this process is currently in the interactive TUI session.
///
/// Maps to: CC `bootstrap/state.ts:getIsInteractive`.
pub fn get_is_interactive() -> bool {
    IS_INTERACTIVE
        .read()
        .map(|is_interactive| *is_interactive)
        .unwrap_or(true)
}

/// Set the interactive-session flag.
///
/// Maps to: CC `bootstrap/state.ts:setIsInteractive`.
pub fn set_is_interactive(value: bool) {
    if let Ok(mut slot) = IS_INTERACTIVE.write() {
        *slot = value;
    }
}

/// Return whether the current session is non-interactive.
///
/// Maps to: CC `bootstrap/state.ts:1057-1059` `getIsNonInteractiveSession` —
/// `!STATE.isInteractive`, nothing else. `main.tsx:1104-1120` is what puts a
/// real value in that slot, and [`crate::main::initialize_is_interactive`] is
/// the port's copy of it.
pub fn get_is_non_interactive_session() -> bool {
    !get_is_interactive() || non_interactive_env_override()
}

/// Test-only seam: `CLAUDE_CODE_NON_INTERACTIVE` / `COMETIX_NON_INTERACTIVE` /
/// `COMETIX_NON_INTERACTIVE_SESSION`.
///
/// CC has no env equivalent — `rg -c CLAUDE_CODE_NON_INTERACTIVE ../rebuild/src`
/// exits 1. These exist because the port had no production writer for
/// [`set_is_interactive`] until `main.tsx:1104-1120` was ported, so a test that
/// needed the headless branch of `getIsNonInteractiveSession()` had only an env
/// var to reach it with (`agent_tool/fork_subagent.rs#fork_veto_environment`,
/// `tools/mod.rs`, `query.rs`, `services/mcp/{config,headers_helper}.rs`).
///
/// Every write to all three names — set, unset and restore — sits after its
/// file's final top-level `#[cfg(test)]`, i.e. inside `mod tests`; no
/// production code sets them. The seam stays for those tests, and `cfg(test)`
/// keeps it out of a real run, where the argv/TTY computation is now the only
/// input, as in CC.
#[cfg(test)]
fn non_interactive_env_override() -> bool {
    // The tests write these through the carrier, so the seam reads it too.
    [
        "CLAUDE_CODE_NON_INTERACTIVE",
        "COMETIX_NON_INTERACTIVE",
        "COMETIX_NON_INTERACTIVE_SESSION",
    ]
    .into_iter()
    .any(|key| {
        crate::utils::env_utils::is_env_truthy(crate::utils::process_env::var(key).as_deref())
    })
}

#[cfg(not(test))]
fn non_interactive_env_override() -> bool {
    false
}

/// Restore [`IS_INTERACTIVE`] on drop, so a test that drives the startup
/// computation cannot leak the headless flag into whatever runs next.
///
/// Same bargain as `test_env::EnvVarGuard`: the caller holds `TEST_ENV_LOCK`
/// to serialise the mutation, this undoes it even through a panic.
#[cfg(test)]
pub struct IsInteractiveGuard {
    previous: bool,
}

#[cfg(test)]
impl IsInteractiveGuard {
    /// Capture the current value; the caller mutates afterwards.
    pub fn capture() -> Self {
        Self {
            previous: get_is_interactive(),
        }
    }
}

#[cfg(test)]
impl Drop for IsInteractiveGuard {
    fn drop(&mut self) {
        set_is_interactive(self.previous);
    }
}

/// CC `clientType: string` (`:80`), `'cli'` (`:305`) until `main.tsx:1151`
/// sets it.
static CLIENT_TYPE: RwLock<String> = RwLock::new(String::new());

/// Maps to: CC `bootstrap/state.ts:1069-1071` `getClientType`.
pub fn get_client_type() -> String {
    let client_type = CLIENT_TYPE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if client_type.is_empty() {
        "cli".to_string()
    } else {
        client_type.clone()
    }
}

/// Maps to: CC `bootstrap/state.ts:1073-1075` `setClientType`.
pub fn set_client_type(client_type: &str) {
    *CLIENT_TYPE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = client_type.to_string();
}

/// Maps to: CC `bootstrap/state.ts:1234-1237`
/// `preferThirdPartyAuthentication`.
pub fn prefer_third_party_authentication() -> bool {
    get_is_non_interactive_session() && get_client_type() != "claude-vscode"
}

/// Maps to: CC `bootstrap/state.ts:1077-1079`
/// `getSdkAgentProgressSummariesEnabled`.
pub fn get_sdk_agent_progress_summaries_enabled() -> bool {
    SDK_AGENT_PROGRESS_SUMMARIES_ENABLED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Maps to: CC `bootstrap/state.ts:1081-1083`
/// `setSdkAgentProgressSummariesEnabled`: an SDK's `initialize` asking for
/// `agentProgressSummaries` (`cli/print.ts:2904-2909`).
pub fn set_sdk_agent_progress_summaries_enabled(value: bool) {
    SDK_AGENT_PROGRESS_SUMMARIES_ENABLED.store(value, std::sync::atomic::Ordering::SeqCst);
}

/// Maps to CC `getKairosActive()`.
pub fn get_kairos_active() -> bool {
    KAIROS_ACTIVE.read().map(|active| *active).unwrap_or(false)
}

/// Maps to CC `setKairosActive(value)`.
pub fn set_kairos_active(value: bool) {
    if let Ok(mut active) = KAIROS_ACTIVE.write() {
        *active = value;
    }
}

/// Maps to CC `getUserMsgOptIn()`.
pub fn get_user_msg_opt_in() -> bool {
    USER_MSG_OPT_IN
        .read()
        .map(|opted_in| *opted_in)
        .unwrap_or(false)
}

/// Maps to CC `setUserMsgOptIn(value)`.
pub fn set_user_msg_opt_in(value: bool) {
    if let Ok(mut opted_in) = USER_MSG_OPT_IN.write() {
        *opted_in = value;
    }
}

/// Return the startup working directory.
///
/// Maps to: CC `bootstrap/state.ts:500-502` `getOriginalCwd`.
pub fn get_original_cwd() -> PathBuf {
    ORIGINAL_CWD
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Get the stable project root directory.
///
/// Unlike [`get_original_cwd`], this is never updated by mid-session
/// EnterWorktreeTool (so skills/history stay stable when entering a throwaway
/// worktree). It IS set at startup by `--worktree`, since that worktree is the
/// session's project. Use for project identity (history, skills, sessions),
/// not file operations.
///
/// Maps to: CC `bootstrap/state.ts:504-513` `getProjectRoot`.
pub fn get_project_root() -> PathBuf {
    PROJECT_ROOT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Override the startup working directory.
///
/// Maps to: CC `bootstrap/state.ts:515-517` `setOriginalCwd`.
pub fn set_original_cwd(cwd: impl Into<PathBuf>) {
    // CC bootstrap/state.ts:516: preserve spelling except Unicode NFC.
    *ORIGINAL_CWD
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        PathBuf::from(cwd.into().to_string_lossy().nfc().collect::<String>());
}

/// Only for the `--worktree` startup flag. Mid-session EnterWorktreeTool must
/// NOT call this — skills/history should stay anchored to where the session
/// started. (CC's ExitWorktreeTool also calls it, on the branch that restores a
/// project root the `--worktree` startup had moved, `ExitWorktreeTool.ts:136`.)
///
/// Maps to: CC `bootstrap/state.ts:519-525` `setProjectRoot` — NFC only.
pub fn set_project_root(cwd: impl Into<PathBuf>) {
    *PROJECT_ROOT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        PathBuf::from(cwd.into().to_string_lossy().nfc().collect::<String>());
}

/// The session's current working directory, global to the process; agents
/// read their own through `utils::cwd::get_cwd`.
///
/// Maps to: CC `bootstrap/state.ts:527-529` `getCwdState`.
pub fn get_cwd_state() -> PathBuf {
    CWD_STATE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:531-533` `setCwdState` — NFC only; the
/// realpath belongs to `utils::shell::set_cwd`.
pub fn set_cwd_state(cwd: impl Into<PathBuf>) {
    *CWD_STATE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        PathBuf::from(cwd.into().to_string_lossy().nfc().collect::<String>());
}

/// Maps to: CC `bootstrap/state.ts` `hasExitedPlanModeInSession()`.
pub fn has_exited_plan_mode_in_session() -> bool {
    HAS_EXITED_PLAN_MODE.read().map(|v| *v).unwrap_or(false)
}

/// Maps to: CC `bootstrap/state.ts` `setHasExitedPlanMode(...)`.
pub fn set_has_exited_plan_mode(value: bool) {
    if let Ok(mut slot) = HAS_EXITED_PLAN_MODE.write() {
        *slot = value;
    }
}

/// Maps to: CC `bootstrap/state.ts` `needsPlanModeExitAttachment()`.
pub fn needs_plan_mode_exit_attachment() -> bool {
    NEEDS_PLAN_MODE_EXIT_ATTACHMENT
        .read()
        .map(|v| *v)
        .unwrap_or(false)
}

/// Maps to: CC `bootstrap/state.ts` `setNeedsPlanModeExitAttachment(...)`.
pub fn set_needs_plan_mode_exit_attachment(value: bool) {
    if let Ok(mut slot) = NEEDS_PLAN_MODE_EXIT_ATTACHMENT.write() {
        *slot = value;
    }
}

/// Maps to: CC `bootstrap/state.ts` `handlePlanModeTransition(from, to)`.
///
/// Clears pending plan_mode_exit attachment when entering plan; sets it when
/// leaving plan so the next turn can inject the exit attachment.
pub fn handle_plan_mode_transition(from_mode: &str, to_mode: &str) {
    if to_mode == "plan" && from_mode != "plan" {
        set_needs_plan_mode_exit_attachment(false);
    }
    if from_mode == "plan" && to_mode != "plan" {
        set_needs_plan_mode_exit_attachment(true);
    }
}

/// Maps to: CC `bootstrap/state.ts` `needsAutoModeExitAttachment()`.
pub fn needs_auto_mode_exit_attachment() -> bool {
    NEEDS_AUTO_MODE_EXIT_ATTACHMENT
        .read()
        .map(|v| *v)
        .unwrap_or(false)
}

/// Maps to: CC `bootstrap/state.ts` `setNeedsAutoModeExitAttachment(...)`.
pub fn set_needs_auto_mode_exit_attachment(value: bool) {
    if let Ok(mut slot) = NEEDS_AUTO_MODE_EXIT_ATTACHMENT.write() {
        *slot = value;
    }
}

/// Maps to: CC `bootstrap/state.ts` `handleAutoModeTransition(from, to)`.
/// Skips auto↔plan (handled by prepareContextForPlanMode / ExitPlanMode).
pub fn handle_auto_mode_transition(from_mode: &str, to_mode: &str) {
    if (from_mode == "auto" && to_mode == "plan") || (from_mode == "plan" && to_mode == "auto") {
        return;
    }
    let from_is_auto = from_mode == "auto";
    let to_is_auto = to_mode == "auto";
    if to_is_auto && !from_is_auto {
        set_needs_auto_mode_exit_attachment(false);
    }
    if from_is_auto && !to_is_auto {
        set_needs_auto_mode_exit_attachment(true);
    }
}

/// Maps to: CC `bootstrap/state.ts:1658-1660` `getLastEmittedDate()`.
pub fn get_last_emitted_date() -> Option<String> {
    LAST_EMITTED_DATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1662-1664` `setLastEmittedDate(date)`.
pub fn set_last_emitted_date(date: Option<String>) {
    *LAST_EMITTED_DATE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = date;
}

/// Return additional directories from the explicit `--add-dir` flag.
///
/// Maps to: CC `bootstrap/state.ts:getAdditionalDirectoriesForClaudeMd`.
pub fn get_additional_directories_for_claude_md() -> Vec<PathBuf> {
    ADDITIONAL_DIRECTORIES_FOR_CLAUDE_MD
        .read()
        .map(|directories| directories.clone())
        .unwrap_or_default()
}

/// Set additional directories from the explicit `--add-dir` flag.
///
/// Maps to: CC `bootstrap/state.ts:setAdditionalDirectoriesForClaudeMd`.
pub fn set_additional_directories_for_claude_md(directories: Vec<PathBuf>) {
    if let Ok(mut slot) = ADDITIONAL_DIRECTORIES_FOR_CLAUDE_MD.write() {
        *slot = directories;
    }
}

/// Maps to CC `bootstrap/state.ts#getAllowedSettingSources`.
pub fn get_allowed_setting_sources() -> Vec<String> {
    ALLOWED_SETTING_SOURCES
        .read()
        .map(|sources| sources.clone())
        .unwrap_or_default()
}

/// Maps to CC `bootstrap/state.ts#setAllowedSettingSources`.
pub fn set_allowed_setting_sources(sources: Vec<String>) {
    if let Ok(mut slot) = ALLOWED_SETTING_SOURCES.write() {
        *slot = sources;
    }
    // Which sources participate in the merge is an input to the cached result.
    crate::utils::settings::settings_cache::reset_settings_cache();
}

/// Maps to CC `bootstrap/state.ts#getAgentColorMap`.
pub fn get_agent_color_map()
-> &'static RwLock<HashMap<String, crate::tools::agent_tool::agent_color_manager::AgentColorName>> {
    &AGENT_COLOR_MAP
}

/// Return the channel allowlist parsed from `--channels` and accepted dev
/// channels.
///
/// Maps to: CC `bootstrap/state.ts:getAllowedChannels`.
pub fn get_allowed_channels() -> Vec<ChannelEntry> {
    ALLOWED_CHANNELS
        .read()
        .map(|channels| channels.clone())
        .unwrap_or_default()
}

/// Set the channel allowlist parsed from `--channels`.
///
/// Maps to: CC `bootstrap/state.ts:setAllowedChannels`.
pub fn set_allowed_channels(entries: Vec<ChannelEntry>) {
    if let Ok(mut slot) = ALLOWED_CHANNELS.write() {
        *slot = entries;
    }
}

/// Maps to: CC `bootstrap/state.ts:82` `'markdown' | 'html' | undefined`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionPreviewFormat {
    Markdown,
    Html,
}

/// Maps to: CC `bootstrap/state.ts:1120-1122` `getQuestionPreviewFormat`.
pub fn get_question_preview_format() -> Option<QuestionPreviewFormat> {
    QUESTION_PREVIEW_FORMAT
        .read()
        .ok()
        .and_then(|format| *format)
}

/// Maps to: CC `bootstrap/state.ts:1124-1126` `setQuestionPreviewFormat`.
pub fn set_question_preview_format(format: Option<QuestionPreviewFormat>) {
    if let Ok(mut slot) = QUESTION_PREVIEW_FORMAT.write() {
        *slot = format;
    }
}

/// Return whether any session channel came from
/// `--dangerously-load-development-channels`.
///
/// Maps to: CC `bootstrap/state.ts:getHasDevChannels`.
pub fn get_has_dev_channels() -> bool {
    HAS_DEV_CHANNELS
        .read()
        .map(|has_dev| *has_dev)
        .unwrap_or(false)
}

/// Set the session-wide dev-channel flag used only for notice copy.
///
/// Maps to: CC `bootstrap/state.ts:setHasDevChannels`.
pub fn set_has_dev_channels(value: bool) {
    if let Ok(mut slot) = HAS_DEV_CHANNELS.write() {
        *slot = value;
    }
}

/// The 1h prompt-cache allowlist latched for the session, `None` until first
/// evaluated.
///
/// Maps to: CC `bootstrap/state.ts:1692-1694` `getPromptCache1hAllowlist`
/// ("session-stable", `:220`).
pub fn get_prompt_cache_1h_allowlist() -> Option<Vec<String>> {
    PROMPT_CACHE_1H_ALLOWLIST
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Maps to: CC `bootstrap/state.ts:1696-1698` `setPromptCache1hAllowlist`.
pub fn set_prompt_cache_1h_allowlist(allowlist: Option<Vec<String>>) {
    *PROMPT_CACHE_1H_ALLOWLIST
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = allowlist;
}

// Registered-hook operations join the established cross-thread synchronous
// store turn. The loader/pruner hold an outer turn across source clear/register
// pairs; readers and independent callback writers cannot observe a half-swap.
// Lock order is always StoreTurn -> REGISTERED_HOOKS, with same-thread reentry.
/// Atomically replace plugin-contributed registered hooks.
///
/// Maps to: CC `bootstrap/state.ts::{clearRegisteredHooks,registerHooks}` as
/// the single observable swap used by `loadPluginHooks()`.
pub fn replace_registered_hooks(config: crate::schemas::hooks::RegisteredHooks) {
    let _turn = crate::state::store::enter_store_turn_segment();
    if let Ok(mut registered) = REGISTERED_HOOKS.write() {
        *registered = (!config.is_empty()).then_some(config);
    }
}

/// Maps to: CC `bootstrap/state.ts:1419-1434` `registerHookCallbacks` — may be
/// called multiple times, so matchers MERGE per event (never overwrite).
pub fn register_hook_callbacks(
    hooks: std::collections::HashMap<String, Vec<crate::schemas::hooks::RegisteredHookMatcher>>,
) {
    let _turn = crate::state::store::enter_store_turn_segment();
    if let Ok(mut registered) = REGISTERED_HOOKS.write() {
        let slot = registered.get_or_insert_with(Default::default);
        for (event, matchers) in hooks {
            slot.entry(event).or_default().extend(matchers);
        }
    }
}

/// Maps to: CC `bootstrap/state.ts#getRegisteredHooks`.
pub fn get_registered_hooks() -> Option<crate::schemas::hooks::RegisteredHooks> {
    let _turn = crate::state::store::enter_store_turn_segment();
    REGISTERED_HOOKS
        .read()
        .ok()
        .and_then(|registered| registered.clone())
}

/// Maps to: CC `bootstrap/state.ts#clearRegisteredHooks`.
pub fn clear_registered_hooks() {
    let _turn = crate::state::store::enter_store_turn_segment();
    if let Ok(mut registered) = REGISTERED_HOOKS.write() {
        *registered = None;
    }
}

/// Maps to: CC `bootstrap/state.ts:1446-1462#clearRegisteredPluginHooks`.
pub fn clear_registered_plugin_hooks() {
    let _turn = crate::state::store::enter_store_turn_segment();
    if let Ok(mut slot) = REGISTERED_HOOKS.write() {
        if let Some(current) = slot.as_mut() {
            current.retain(|_, matchers| {
                matchers.retain(|matcher| matcher.plugin_root.is_none());
                !matchers.is_empty()
            });
            if current.is_empty() {
                *slot = None;
            }
        }
    }
}

/// Maps to: CC `bootstrap/state.ts#setSessionTrustAccepted`.
pub fn set_session_trust_accepted(accepted: bool) {
    if let Ok(mut slot) = SESSION_TRUST_ACCEPTED.write() {
        *slot = accepted;
    }
}

/// Maps to: CC `bootstrap/state.ts#getSessionTrustAccepted`.
pub fn get_session_trust_accepted() -> bool {
    SESSION_TRUST_ACCEPTED
        .read()
        .map(|accepted| *accepted)
        .unwrap_or(false)
}

/// Maps to: CC `bootstrap/state.ts#setSessionPersistenceDisabled`.
pub fn set_session_persistence_disabled(disabled: bool) {
    if let Ok(mut slot) = SESSION_PERSISTENCE_DISABLED.write() {
        *slot = disabled;
    }
}

/// Maps to: CC `bootstrap/state.ts#isSessionPersistenceDisabled`.
pub fn is_session_persistence_disabled() -> bool {
    SESSION_PERSISTENCE_DISABLED
        .read()
        .map(|disabled| *disabled)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    /// CC `state.ts:260-298`: `originalCwd`, `projectRoot` and `cwd` start as
    /// one value, the process cwd realpath'd and then NFC-normalized. The
    /// slots are lazies, so this runs in a child process whose harness pin
    /// names a symlink to an NFD-spelled directory; nothing has read the
    /// state there before the body does.
    #[cfg(unix)]
    #[test]
    fn initial_cwd_slots_match_official_realpath_then_nfc() {
        let fixture_link = crate::utils::node_os::tmpdir()
            .join(format!(
                "cometix-initial-cwd-{}",
                uuid::Uuid::new_v4().simple()
            ))
            .join("link");
        if !crate::utils::test_env::in_child_process(
            module_path!(),
            "initial_cwd_slots_match_official_realpath_then_nfc",
            &[("COMETIX_TEST_PROJECT_DIR", fixture_link.to_str())],
        ) {
            return;
        }

        let link = std::path::PathBuf::from(
            crate::utils::process_env::var("COMETIX_TEST_PROJECT_DIR").unwrap(),
        );
        let root = link.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(root.join("cafe\u{0301}")).unwrap();
        std::os::unix::fs::symlink("cafe\u{0301}", &link).unwrap();
        let expected = std::fs::canonicalize(&root).unwrap().join("caf\u{00e9}");

        let observed = (
            super::get_original_cwd(),
            super::get_project_root(),
            super::get_cwd_state(),
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(observed, (expected.clone(), expected.clone(), expected));
    }

    /// CC `state.ts:272-275`: when realpath fails, the raw cwd is kept and
    /// only NFC-normalized. The child's harness pin names a path that does
    /// not exist, spelled NFD.
    #[test]
    fn initial_cwd_slots_match_official_nfc_only_when_realpath_fails() {
        let missing = crate::utils::node_os::tmpdir()
            .join(format!(
                "cometix-initial-cwd-missing-{}",
                uuid::Uuid::new_v4().simple()
            ))
            .join("cafe\u{0301}");
        if !crate::utils::test_env::in_child_process(
            module_path!(),
            "initial_cwd_slots_match_official_nfc_only_when_realpath_fails",
            &[("COMETIX_TEST_PROJECT_DIR", missing.to_str())],
        ) {
            return;
        }

        let pinned = std::path::PathBuf::from(
            crate::utils::process_env::var("COMETIX_TEST_PROJECT_DIR").unwrap(),
        );
        let expected = pinned.parent().unwrap().join("caf\u{00e9}");

        assert_eq!(
            (
                super::get_original_cwd(),
                super::get_project_root(),
                super::get_cwd_state(),
            ),
            (expected.clone(), expected.clone(), expected)
        );
    }
}
