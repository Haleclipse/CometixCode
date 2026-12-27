//! Hardcoded feature-switch collection for CC GrowthBook-controlled gates.
//!
//! Maps to CC GrowthBook feature reads such as
//! `getFeatureValue_CACHED_MAY_BE_STALE(...)` and
//! `getFeatureValue_CACHED_WITH_REFRESH(...)`, but intentionally does not
//! implement cloud delivery, cache parsing, refresh windows, or config override
//! ingestion. Cometix keeps a single source-controlled switch table instead.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FeatureFlag {
    /// Maps to CC GrowthBook `tengu_immediate_model_command`.
    ImmediateModelCommand,
    /// Maps to CC GrowthBook `tengu_keybinding_customization_release`.
    KeybindingCustomization,
    /// Maps to CC GrowthBook external-user killswitch `tengu_amber_flint`.
    AgentSwarmsExternalKillswitch,
    /// Maps to CC GrowthBook `tengu_slate_prism` (SDK agent progress
    /// summaries; fallback true, `cli/print.ts:2904-2909`).
    SdkAgentProgressSummaries,
    /// Maps to CC GrowthBook `tengu_amber_stoat` (Explore/Plan built-in
    /// agents A/B gate; fallback true).
    BuiltinExplorePlanAgents,
    /// Maps to CC GrowthBook voice-mode killswitch `tengu_amber_quartz_disabled`.
    VoiceModeDisabledKillswitch,
    /// Maps to CC GrowthBook channels runtime gate `tengu_harbor`.
    ChannelsEnabled,
    /// Maps to CC GrowthBook channel permission-relay gate `tengu_harbor_permissions`.
    ChannelPermissionRelay,
    /// Maps to CC GrowthBook `tengu_kairos_cron`.
    KairosCron,
    /// Maps to CC GrowthBook `tengu_kairos_cron_durable`.
    DurableCron,
    /// Maps to CC GrowthBook `tengu_slate_heron`.
    TimeBasedMicrocompact,
    /// Maps to CC GrowthBook `tengu_surreal_dali`.
    RemoteTrigger,
    /// Maps to CC GrowthBook `tengu_glacier_2xr`.
    DeferredToolsDelta,
    /// Maps to CC Statsig/GrowthBook gate `tengu_toolref_defer_j8m`.
    ToolReferenceSiblingRelocation,
    /// Maps to CC Statsig/GrowthBook gate `tengu_streaming_tool_execution2`.
    StreamingToolExecution,
    /// Maps to CC Statsig/GrowthBook gate `tengu_scratch`.
    Scratchpad,
    /// Maps to CC GrowthBook `tengu_moth_copse` memory skip-index gate.
    MemorySkipIndex,
    /// Maps to CC GrowthBook `tengu_coral_fern` memory search-guidance gate.
    MemorySearchPastContext,
    /// Maps to CC GrowthBook `tengu_otk_slot_v1` max-output escalation gate.
    MaxOutputTokensEscalation,
    /// Maps to CC GrowthBook `tengu_plum_vx3` WebSearch Haiku/tool-choice gate.
    WebSearchSmallFastModel,
    /// Maps to CC `feature('NEW_INIT')` build feature.
    NewInit,
    /// Maps to CC `feature('BREAK_CACHE_COMMAND')` build feature.
    BreakCacheCommand,
    /// Maps to CC `feature('HISTORY_PICKER')` build feature.
    HistoryPicker,
    /// Maps to CC `feature('FORK_SUBAGENT')` build feature.
    ForkSubagent,
    /// Maps to CC `feature('COORDINATOR_MODE')` build feature.
    CoordinatorMode,
    /// Maps to CC `feature('PROACTIVE')` build feature.
    Proactive,
    /// Maps to CC `feature('KAIROS')` build feature (distinct from KairosCron GrowthBook).
    Kairos,
    /// Maps to CC `feature('KAIROS_CHANNELS')` build feature; every CC reader
    /// pairs it as `feature('KAIROS') || feature('KAIROS_CHANNELS')`
    /// (`main.tsx:2469/:5294`, `utils/messages.ts:4669`,
    /// `AskUserQuestionTool.tsx:232`, `EnterPlanModeTool.ts:61`,
    /// `ExitPlanModeV2Tool.ts:172`, `components/LogoV2/LogoV2.tsx:61`).
    KairosChannels,
    /// Maps to CC `feature('KAIROS_PUSH_NOTIFICATION')` build feature; every CC
    /// reader pairs it as `feature('KAIROS') || feature('KAIROS_PUSH_NOTIFICATION')`
    /// (`tools/ConfigTool/supportedSettings.ts:164`, `tools.ts:46`,
    /// `components/Settings/Config.tsx:766/:791`).
    KairosPushNotification,
    /// Maps to CC `feature('KAIROS_BRIEF')` build feature; lets Brief ship
    /// independently of the rest of Kairos.
    KairosBrief,
    /// Maps to CC GrowthBook `tengu_kairos_brief`.
    KairosBriefEntitlement,
    /// Maps to CC `feature('TRANSCRIPT_CLASSIFIER')` build feature.
    TranscriptClassifier,
    /// Maps to CC `feature('BASH_CLASSIFIER')` build feature. Distinct from
    /// CC's runtime `isClassifierPermissionsEnabled()`
    /// (`utils/permissions/bashClassifier.ts:24-26`), which the external stub
    /// hardcodes to `false`: the build flag decides which code EXISTS.
    BashClassifier,
    /// Maps to CC `feature('POWERSHELL_AUTO_MODE')` build feature
    /// (`utils/permissions/yoloClassifier.ts:1402`, `:498`).
    PowershellAutoMode,
    /// Maps to CC `feature('AGENT_MEMORY_SNAPSHOT')` build feature
    /// (`loadAgentsDir.ts:348`, `main.tsx:3279`).
    AgentMemorySnapshot,
    /// Maps to CC `feature('TOKEN_BUDGET')` build feature (`query.ts:280`,
    /// `:1308`, `constants/prompts.ts:538`, `REPL.tsx:3903`).
    TokenBudget,
    /// Maps to CC `feature('UNATTENDED_RETRY')` build feature
    /// (`services/api/withRetry.ts:100-104`).
    UnattendedRetry,
    /// Maps to CC `feature('CACHED_MICROCOMPACT')` build feature
    /// (`services/compact/microCompact.ts:276`, `query.ts:423`).
    CachedMicrocompact,
    /// Maps to CC `feature('CONTEXT_COLLAPSE')` build feature (`query.ts:18`,
    /// `services/compact/autoCompact.ts:179/:215`).
    ContextCollapse,
    /// Maps to CC `feature('SKIP_DETECTION_WHEN_AUTOUPDATES_DISABLED')` build
    /// feature (`components/AutoUpdaterWrapper.tsx:39-47`).
    SkipDetectionWhenAutoupdatesDisabled,
    /// Maps to CC `feature('HISTORY_SNIP')` build feature (`query.ts:401`,
    /// `utils/collapseReadSearch.ts:37/:181`).
    HistorySnip,
    /// Maps to CC `feature('TREE_SITTER_BASH')` build feature
    /// (`utils/bash/parser.ts:51/:65/:108`); the Bash permission check reads
    /// it through `parseCommandRaw`.
    TreeSitterBash,
    /// Maps to CC `feature('TREE_SITTER_BASH_SHADOW')` build feature
    /// (`utils/bash/parser.ts:51/:108`, `tools/BashTool/bashPermissions.ts:1683`).
    TreeSitterBashShadow,
    /// Maps to CC `feature('TEAMMEM')` build feature: which team-memory code
    /// exists. Distinct from `TeamMemory`, the GrowthBook gate behind
    /// `isTeamMemoryEnabled()`.
    TeamMem,
    /// Maps to CC `feature('CHICAGO_MCP')` build feature (Computer Use:
    /// `main.tsx:2292`, `services/mcp/config.ts:1512`).
    ChicagoMcp,
    /// Maps to CC `feature('WEB_BROWSER_TOOL')` build feature (the Claude in
    /// Chrome auto-enable hint: `main.tsx:2380-2385`).
    WebBrowserTool,
    /// Maps to CC `feature('AGENT_TRIGGERS')` build feature (cron tools:
    /// `tools/ScheduleCronTool/prompt.ts:37`, `constants/tools.ts:85`).
    AgentTriggers,
    /// Maps to CC `feature('AGENT_TRIGGERS_REMOTE')` build feature (the
    /// schedule bundled skill: `skills/bundled/index.ts:56-63`).
    AgentTriggersRemote,
    /// Maps to CC `feature('BUILDING_CLAUDE_APPS')` build feature (the
    /// claude-api bundled skill: `skills/bundled/index.ts:64-69`).
    BuildingClaudeApps,
    /// Maps to CC `feature('KAIROS_DREAM')` build feature (the dream bundled
    /// skill, OR-ed with KAIROS: `skills/bundled/index.ts:35-40`).
    KairosDream,
    /// Maps to CC `feature('REVIEW_ARTIFACT')` build feature (the hunter
    /// bundled skill: `skills/bundled/index.ts:41-46`).
    ReviewArtifact,
    /// Maps to CC `feature('RUN_SKILL_GENERATOR')` build feature (the
    /// run-skill-generator bundled skill: `skills/bundled/index.ts:73-78`).
    RunSkillGenerator,
    /// Maps to CC `feature('LODESTONE')` build feature (deep links:
    /// `utils/settings/types.ts:808`, `main.tsx:945/:5151`).
    Lodestone,
    /// Maps to CC `feature('MCP_RICH_OUTPUT')` build feature
    /// (`tools/MCPTool/UI.tsx:58/:167/:189`).
    McpRichOutput,
    /// Maps to CC `feature('QUICK_SEARCH')` build feature
    /// (`keybindings/defaultBindings.ts:52`, `PromptInput.tsx:2202/:2806`).
    QuickSearch,
    /// Maps to CC `feature('TEMPLATES')` build feature
    /// (`utils/markdownConfigLoader.ts:35`, `utils/permissions/filesystem.ts:1520`).
    Templates,
    /// Maps to CC `feature('BG_SESSIONS')` build feature
    /// (`entrypoints/cli.tsx:185-215`: `ps`/`logs`/`attach`/`kill`, `--bg`).
    BgSessions,
    /// Maps to CC `feature('DAEMON')` build feature
    /// (`entrypoints/cli.tsx:109`, `:171`: `--daemon-worker`, `daemon`).
    Daemon,
    /// Maps to CC `feature('BYOC_ENVIRONMENT_RUNNER')` build feature
    /// (`entrypoints/cli.tsx:233`: `environment-runner`).
    ByocEnvironmentRunner,
    /// Maps to CC `feature('SELF_HOSTED_RUNNER')` build feature
    /// (`entrypoints/cli.tsx:245`: `self-hosted-runner`).
    SelfHostedRunner,
    /// Maps to CC `feature('ULTRATHINK')` build feature
    /// (`utils/thinking.ts:20`).
    Ultrathink,
    /// Maps to CC GrowthBook `tengu_turtle_carbon`, the ultrathink rollout
    /// (`utils/thinking.ts:23`, fallback true).
    UltrathinkRollout,
    /// Maps to CC GrowthBook `tengu_review_bughunter_config`'s `enabled`
    /// (`commands/review/ultrareviewEnabled.ts:8-14`, fallback `null`).
    UltrareviewConfig,
    /// Maps to CC GrowthBook `tengu_kairos_brief_config`'s
    /// `enable_slash_command` (`commands/brief.ts:20-45`, default false).
    KairosBriefConfig,
    /// Maps to CC GrowthBook `tengu_hive_evidence` (TodoWrite verification nudge).
    HiveEvidence,
    /// Maps to CC GrowthBook `tengu_destructive_command_warning`.
    DestructiveCommandWarning,
    /// Maps to CC GrowthBook `tengu_read_dedup_killswitch`.
    ReadDedupKillswitch,
    /// Maps to CC GrowthBook `tengu_compact_line_prefix_killswitch`.
    CompactLinePrefixKillswitch,
    /// Maps to CC GrowthBook `tengu_skill_dynamic_discovery`.
    DynamicSkillDiscovery,
    /// Maps to CC `feature('BRIDGE_MODE')` build feature.
    BridgeMode,
    /// Maps to CC build feature `MCP_SKILLS` (off in CC 2.1.88's build).
    McpSkills,
    /// Maps to CC build feature `EXPERIMENTAL_SKILL_SEARCH`.
    ExperimentalSkillSearch,
    /// Maps to CC `feature('UDS_INBOX')` build feature.
    UdsInbox,
    /// Maps to CC GrowthBook `tengu_satin_quoll` per-tool output-size override map.
    PersistThresholdOverrides,
    /// Maps to CC GrowthBook `tengu_auto_mode_config` JSON config.
    AutoModeConfig,
    /// Maps to CC Statsig/GrowthBook gate `tengu_tool_pear`.
    StrictToolSchemas,
    /// Maps to CC GrowthBook `tengu_fgts`.
    FineGrainedToolStreaming,
    /// Maps to CC GrowthBook `tengu_amber_wren` Read-limits override map.
    FileReadLimitsOverride,
    /// Maps to CC GrowthBook `tengu_ccr_bridge` Remote Control entitlement.
    RemoteControlEntitlement,
    /// Maps to CC GrowthBook `tengu_hawthorn_steeple` tool-result content-replacement gate.
    ToolResultContentReplacement,
    /// Maps to CC GrowthBook `tengu_hawthorn_window` per-message budget override.
    PerMessageBudgetLimitOverride,
    /// Maps to CC GrowthBook `tengu_prompt_cache_1h_config`.
    /// @cometix offset: final 1P `ttl: "1h"` switch. The allowlist itself is
    /// settings.json `promptCache1h.allowlist`. Vertex / Foundry / Bedrock
    /// keep the official `should1hCacheTTL` path.
    PromptCache1hConfig,
    /// Maps to CC GrowthBook `tengu_attribution_header` (fallback true).
    AttributionHeader,
    /// Maps to CC GrowthBook `tengu_quartz_lantern` remote single-file git diff gate.
    RemoteGitDiff,
    /// Maps to CC GrowthBook `tengu_chomp_inflection` prompt-suggestion cohort gate.
    PromptSuggestion,
    /// Maps to CC GrowthBook `tengu_terminal_sidebar`: the gate on /config's
    /// "Show status in terminal tab" row (`Config.tsx:554`) and on REPL's
    /// `useTabStatus` (`REPL.tsx:1636-1641`, not yet ported).
    TerminalSidebar,
    /// Maps to CC GrowthBook `tengu_harbor_ledger` channel allowlist payload.
    ChannelAllowlistLedger,
    /// Maps to CC GrowthBook `tengu_herring_clock` team-memory cohort gate.
    TeamMemory,
    /// Maps to CC GrowthBook `tengu_paper_halyard`: project and local memory
    /// files are left out (`claudemd.ts:1158`, `attachments.ts:1823`).
    SkipProjectLevelMemory,
    /// Maps to CC GrowthBook `tengu_lapis_finch` plugin hint-recommendation gate.
    PluginHintRecommendation,
    /// Maps to CC GrowthBook dynamic config `tengu_desktop_upsell`.
    DesktopUpsell,
    /// Maps to CC GrowthBook dynamic config `tengu-top-of-feed-tip`.
    EmergencyTip,
    /// Maps to CC GrowthBook `tengu_iron_gate_closed` auto-mode classifier fail-closed gate.
    IronGateClosed,
    /// Maps to CC GrowthBook `tengu_amber_prism` (`utils/messages.ts:188`), the
    /// gate `withMemoryCorrectionHint` pairs with `isAutoMemoryEnabled()`.
    MemoryCorrectionHint,
    /// Maps to CC GrowthBook dynamic config `tengu_onyx_plover`'s `enabled`
    /// (`services/autoDream/config.ts:16-20`), the auto-dream default when
    /// the `autoDreamEnabled` setting is unset.
    AutoDream,
    /// Maps to CC GrowthBook `tengu_workflows_enabled` (official fallback true).
    WorkflowsEnabled,
    /// Maps to CC GrowthBook `tengu_disable_keepalive_on_econnreset`
    /// (`services/api/withRetry.ts:220-223`, fallback false).
    DisableKeepaliveOnEconnreset,
    /// Maps to CC GrowthBook `tengu_pebble_leaf_prune`
    /// (`utils/sessionStorage.ts:3731`, fallback false).
    PebbleLeafPrune,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureSwitch {
    pub flag: FeatureFlag,
    pub cc_growthbook_name: &'static str,
    pub enabled: bool,
    pub note: &'static str,
}

/// Maps to CC GrowthBook defaults, frozen as source-controlled constants.
///
/// Change this table, not runtime config/cache parsing, when Cometix needs a
/// different behavior for an upstream GrowthBook-controlled feature.
pub const FEATURE_SWITCHES: &[FeatureSwitch] = &[
    FeatureSwitch {
        flag: FeatureFlag::ImmediateModelCommand,
        cc_growthbook_name: "tengu_immediate_model_command",
        enabled: false,
        note: "External /model immediate command gate; the anthropic_internal build remains enabled separately.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KeybindingCustomization,
        cc_growthbook_name: "tengu_keybinding_customization_release",
        enabled: true,
        note: "Local keybindings loader/template/editor path is wired; remote GrowthBook delivery is represented by this source-controlled release switch.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AgentSwarmsExternalKillswitch,
        cc_growthbook_name: "tengu_amber_flint",
        enabled: true,
        note: "External agent-swarms kill switch default; env/--agent-teams opt-in is checked separately.",
    },
    FeatureSwitch {
        flag: FeatureFlag::SdkAgentProgressSummaries,
        cc_growthbook_name: "tengu_slate_prism",
        enabled: true,
        note: "CC fallback true: an SDK initialize asking for agentProgressSummaries turns the periodic sub-agent summaries on (cli/print.ts:2904-2909, services/AgentSummary/agentSummary.ts). The same GrowthBook name is read again at utils/betas.ts:295 with the fallback false (the internal connector-text summarization beta, not ported): that reader must not reuse this entry.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BuiltinExplorePlanAgents,
        cc_growthbook_name: "tengu_amber_stoat",
        enabled: true,
        note: "Explore/Plan built-in agents gate; CC fallback true ('3P default: true — Bedrock/Vertex keep agents enabled'), A/B treatment false is the exception. Build feature BUILTIN_EXPLORE_PLAN_AGENTS is ON in production (SrcRef build.ts:45).",
    },
    FeatureSwitch {
        flag: FeatureFlag::VoiceModeDisabledKillswitch,
        cc_growthbook_name: "tengu_amber_quartz_disabled",
        enabled: false,
        note: "Voice-mode emergency-off GrowthBook flag; default false means voice UI is not killed when the build feature and auth allow it.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ChannelsEnabled,
        cc_growthbook_name: "tengu_harbor",
        enabled: false,
        note: "MCP channel notifications runtime gate; stays off until channel/MCP runtime safety is ported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ChannelPermissionRelay,
        cc_growthbook_name: "tengu_harbor_permissions",
        enabled: false,
        note: "Channel permission relay remains disabled by default; channel callback/request/response plumbing is ported behind the official GrowthBook gate.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosCron,
        cc_growthbook_name: "tengu_kairos_cron",
        enabled: true,
        note: "Cron scheduler runtime switch; build/tool port gates may still keep cron tools unavailable.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DurableCron,
        cc_growthbook_name: "tengu_kairos_cron_durable",
        enabled: true,
        note: "Official default true; durable store, polling scheduler, and lease lock are wired.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TimeBasedMicrocompact,
        cc_growthbook_name: "tengu_slate_heron",
        enabled: false,
        note: "Time-based microcompact default remains disabled unless a local seam opts in explicitly.",
    },
    FeatureSwitch {
        flag: FeatureFlag::RemoteTrigger,
        cc_growthbook_name: "tengu_surreal_dali",
        enabled: false,
        note: "Remote trigger API remains disabled until CCR auth/policy/network execution is ported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DeferredToolsDelta,
        cc_growthbook_name: "tengu_glacier_2xr",
        enabled: false,
        note: "Deferred-tool delta announcements use the pre-gate available-deferred-tools wording by default.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ToolReferenceSiblingRelocation,
        cc_growthbook_name: "tengu_toolref_defer_j8m",
        enabled: false,
        note: "Off: normalizeMessagesForAPI adds the \"Tool loaded.\" sibling after tool_reference results; the relocation pass the gate enables (relocateToolReferenceSiblings) is not ported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::StreamingToolExecution,
        cc_growthbook_name: "tengu_streaming_tool_execution2",
        enabled: false,
        note: "StreamingToolExecutor stays disabled by default; staged tools can start/drain during model streaming and surface interactive prompts before final drain while full CC parity remains pending.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Scratchpad,
        cc_growthbook_name: "tengu_scratch",
        enabled: false,
        note: "Scratchpad prompt/filesystem helpers are ported, but the GrowthBook gate remains disabled by default like an unavailable external cohort.",
    },
    FeatureSwitch {
        flag: FeatureFlag::MemorySkipIndex,
        cc_growthbook_name: "tengu_moth_copse",
        enabled: false,
        note: "Auto-memory MEMORY.md index guidance remains enabled by default; skip-index prompt shape is wired for parity but gated off.",
    },
    FeatureSwitch {
        flag: FeatureFlag::MemorySearchPastContext,
        cc_growthbook_name: "tengu_coral_fern",
        enabled: false,
        note: "Memory/transcript search guidance is wired but disabled by default until the upstream cohort is enabled locally.",
    },
    FeatureSwitch {
        flag: FeatureFlag::MaxOutputTokensEscalation,
        cc_growthbook_name: "tengu_otk_slot_v1",
        enabled: false,
        note: "Max-output 8k-to-64k escalation gate keeps the upstream default false until the cohort is enabled locally.",
    },
    FeatureSwitch {
        flag: FeatureFlag::WebSearchSmallFastModel,
        cc_growthbook_name: "tengu_plum_vx3",
        enabled: false,
        note: "WebSearch uses the main-loop model by default; the Haiku/tool-choice experiment remains disabled unless explicitly enabled in source.",
    },
    FeatureSwitch {
        flag: FeatureFlag::NewInit,
        cc_growthbook_name: "NEW_INIT",
        enabled: true,
        note: "Build feature is present; /init still requires the anthropic_internal build or CLAUDE_CODE_NEW_INIT at runtime.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BreakCacheCommand,
        cc_growthbook_name: "BREAK_CACHE_COMMAND",
        enabled: false,
        note: "Ant-only cache-breaker system-context injection remains disabled unless explicitly enabled in source.",
    },
    FeatureSwitch {
        flag: FeatureFlag::HistoryPicker,
        cc_growthbook_name: "HISTORY_PICKER",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:50`
        // `HISTORY_PICKER: false` ("official 2.1.88: bundle token-distance
        // search").
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:50, off in the official 2.1.88 build. Where on, ctrl+r opens PromptInput's history picker (PromptInput.tsx:2226-2238) and useHistorySearch's inline history:search binding is inactive (useHistorySearch.ts:236-241).",
    },
    FeatureSwitch {
        flag: FeatureFlag::ForkSubagent,
        cc_growthbook_name: "FORK_SUBAGENT",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:46`
        // `FORK_SUBAGENT: false` ("official 2.1.88: gated modules absent
        // from its sourcemap"), so production CC evaluates
        // `feature('FORK_SUBAGENT')` to false and so does this table.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:46, off in the official 2.1.88 build. The build flag only decides which code EXISTS; forkSubagent.ts:33-38 is the runtime gate and still returns false under coordinator mode and non-interactive sessions, which is_fork_subagent_enabled mirrors. With it on, the Agent tool omits run_in_background from its schema (AgentTool.tsx:252-254), its description carries the fork sections and the fork examples (prompt.ts:78-113/:115-154), a missing subagent_type selects the synthetic fork agent instead of general-purpose (AgentTool.tsx:480-483), and forceAsync routes EVERY spawn through the async <task-notification> model (:812).",
    },
    FeatureSwitch {
        flag: FeatureFlag::CoordinatorMode,
        cc_growthbook_name: "COORDINATOR_MODE",
        // scripts/build.ts:115 `COORDINATOR_MODE: isDev`: off in the
        // production build, so CLAUDE_CODE_COORDINATOR_MODE does nothing
        // there and no session is stamped with the mode it runs in.
        enabled: false,
        note: "Build feature for coordinator system prompt / mode detection; scripts/build.ts:115 sets it to isDev, off in production. Where on, the runtime still requires CLAUDE_CODE_COORDINATOR_MODE. Tests of the code it gates turn it on with test_env::FeatureOverrideGuard.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Proactive,
        cc_growthbook_name: "PROACTIVE",
        enabled: false,
        note: "proactive/index.ts is no-source in rebuild; keep off until proactive runtime is ported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Kairos,
        cc_growthbook_name: "KAIROS",
        enabled: false,
        note: "Build feature for Kairos/proactive agent-append path; distinct from tengu_kairos_cron GrowthBook.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosChannels,
        cc_growthbook_name: "KAIROS_CHANNELS",
        // Deviation: SrcRef `scripts/build.ts:109` has `KAIROS_CHANNELS:
        // true` (the official 2.1.88 build ships the channel components).
        // Kept off with ChannelsEnabled: the channels feature — the
        // `--channels` flags (`main.tsx:2462-2560`, `:5294-5307`), the
        // development-channels confirmation (`interactiveHelpers.tsx:331-390`)
        // — is not ported and is its own batch, and the gated readers would
        // otherwise run on every MCP connection.
        enabled: false,
        note: "Build feature for the channels-only Kairos slice; CC always reads it OR-ed with KAIROS. A registered deviation from SrcRef scripts/build.ts:109 (on): off until the channels feature is ported as its own batch.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosPushNotification,
        cc_growthbook_name: "KAIROS_PUSH_NOTIFICATION",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:112` lists
        // `KAIROS_PUSH_NOTIFICATION: isDev`, i.e. OFF in production.
        enabled: false,
        note: "Build feature for the push-notification-only Kairos slice; CC always reads it OR-ed with KAIROS. The Config push-notification settings (supportedSettings.ts:164-185) and /config's notification label and push rows (Settings/Config.tsx:766/:791, components/settings/items.rs) honour the OR; PushNotificationTool is unported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosBrief,
        cc_growthbook_name: "KAIROS_BRIEF",
        enabled: true,
        note: "Build feature that ships SendUserMessage independently of KAIROS; activation still requires the official opt-in plus entitlement.",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosBriefEntitlement,
        cc_growthbook_name: "tengu_kairos_brief",
        enabled: false,
        note: "Official default false; CLAUDE_CODE_BRIEF and assistant mode grant entitlement without it.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TranscriptClassifier,
        cc_growthbook_name: "TRANSCRIPT_CLASSIFIER",
        // Maps to CC feature('TRANSCRIPT_CLASSIFIER'). Enable the gate so L3/L4
        // Auto Mode wiring is live; classifyYoloAction may still return
        // unavailable until L5 lands (permissions fall through to ask).
        enabled: true,
        note: "Auto-mode classifier gate; L5 API may still return unavailable.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BashClassifier,
        cc_growthbook_name: "BASH_CLASSIFIER",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:76`
        // `BASH_CLASSIFIER: false` ("official 2.1.88: bundle token-distance
        // search"), so production CC evaluates `feature(...)` to false.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:76, off in the official 2.1.88 build. Where on, it selects which classifier code exists (rule-hint copy in buildYoloRejectionMessage, pendingClassifierCheck plumbing). The runtime half stays disabled separately: utils/permissions/bash_classifier.rs mirrors CC's external stub isClassifierPermissionsEnabled() -> false.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PowershellAutoMode,
        cc_growthbook_name: "POWERSHELL_AUTO_MODE",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:83`
        // `POWERSHELL_AUTO_MODE: false`, so production CC evaluates
        // `feature(...)` to false for both audiences.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:83, off in the official 2.1.88 build. Where on, buildYoloSystemPrompt adds POWERSHELL_DENY_GUIDANCE to the deny list when the internal permissions template is in use (yoloClassifier.ts:498-507).",
    },
    FeatureSwitch {
        flag: FeatureFlag::AgentMemorySnapshot,
        cc_growthbook_name: "AGENT_MEMORY_SNAPSHOT",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:79`
        // `AGENT_MEMORY_SNAPSHOT: false` ("official 2.1.88: bundle
        // token-distance search"), so production CC evaluates `feature(...)`
        // to false.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:79, off in the official 2.1.88 build. Where on, the project-snapshot bootstrap for user-scope agent memory runs at definition load; the prompt-update half only records pendingSnapshotUpdate because SnapshotUpdateDialog is a @generated-stub in CC 2.1.88.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TokenBudget,
        cc_growthbook_name: "TOKEN_BUDGET",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:56`
        // `TOKEN_BUDGET: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:56, off in the official 2.1.88 build. Where on, the system prompt carries the token_budget section (constants/prompts.ts:538-551), REPL parses a '+500k'-style budget from the submitted prompt (REPL.tsx:3903-3907), and the query loop continues the turn with a meta nudge until the budget is spent (query.ts:1308-1355). Only REPL snapshots a turn budget, so a QueryEngine query carries none. Not ported under it: the output_token_usage attachment (attachments.ts:3829), the Spinner budget line (Spinner.tsx:353), the prompt highlight (PromptInput.tsx:779), the snapshot resets on abort and turn end (REPL.tsx:2850/:3986), and REPL's fallback to the budget already in force when the prompt names none.",
    },
    FeatureSwitch {
        flag: FeatureFlag::UnattendedRetry,
        cc_growthbook_name: "UNATTENDED_RETRY",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:65`
        // `UNATTENDED_RETRY: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:65, off in the official 2.1.88 build. Where on, CLAUDE_CODE_UNATTENDED_RETRY retries 429/529 without the attempt cap, with heartbeats (withRetry.ts:100-104).",
    },
    FeatureSwitch {
        flag: FeatureFlag::CachedMicrocompact,
        cc_growthbook_name: "CACHED_MICROCOMPACT",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:55`
        // `CACHED_MICROCOMPACT: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:55, off in the official 2.1.88 build. Where on, main-thread microcompact takes the cache-editing path (microCompact.ts:276-285) and requests carry cache_edits blocks. cachedMicrocompact.ts and cachedMCConfig.ts are generated stubs in 2.1.88, so the port's enable switch (COMETIX_CACHED_MICROCOMPACT, CLAUDE_CODE_CACHED_MICROCOMPACT) and model-support check are its own.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ContextCollapse,
        cc_growthbook_name: "CONTEXT_COLLAPSE",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:52`
        // `CONTEXT_COLLAPSE: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:52, off in the official 2.1.88 build. services/contextCollapse/index.ts is a generated stub in 2.1.88; the port's is_context_collapse_enabled reads COMETIX_/CLAUDE_CODE_/CLAUDE_CONTEXT_COLLAPSE. Where on and enabled, autocompact stands down for collapse (autoCompact.ts:215-222) and a prompt-too-long error is withheld (query.ts:800-809) for its drain (:1089-1093), but the port's collapse core is a no-op, so nothing takes over.",
    },
    FeatureSwitch {
        flag: FeatureFlag::SkipDetectionWhenAutoupdatesDisabled,
        cc_growthbook_name: "SKIP_DETECTION_WHEN_AUTOUPDATES_DISABLED",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:70`
        // `SKIP_DETECTION_WHEN_AUTOUPDATES_DISABLED: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:70, off in the official 2.1.88 build. Where on, AutoUpdaterWrapper skips installation-type detection while auto-updates are disabled and mounts no updater (AutoUpdaterWrapper.tsx:39-47); off, detection runs and each updater applies its own disabled guard.",
    },
    FeatureSwitch {
        flag: FeatureFlag::HistorySnip,
        cc_growthbook_name: "HISTORY_SNIP",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:51`
        // `HISTORY_SNIP: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:51, off in the official 2.1.88 build. Where on, the query loop runs snipCompactIfNeeded before microcompact (query.ts:401-409) and a collapsed read/search group absorbs the Snip tool silently (collapseReadSearch.ts:181). snipCompact.ts and the Snip tool are generated stubs in 2.1.88, and the port's snip compaction is a no-op.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TreeSitterBash,
        cc_growthbook_name: "TREE_SITTER_BASH",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:134`
        // `TREE_SITTER_BASH: isDev`, so production CC evaluates
        // `feature(...)` to false for both audiences.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:134, on only in a dev build. Where on, parseCommand parses (parser.ts:65), so ParsedCommand reads the tree instead of the regex (ParsedCommand.ts:240-248), and with TREE_SITTER_BASH_SHADOW off the Bash permission check decides on the AST (bashPermissions.ts:1688-1696). The corpus oracles' second column is CC built that way. Not ported: the permission dialog's async prefix refinement (prefix.ts:35 via BashPermissionRequest.tsx:254), which parses only with this on and keeps the initial prefix in the official build, as the port does.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TreeSitterBashShadow,
        cc_growthbook_name: "TREE_SITTER_BASH_SHADOW",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:135`
        // `TREE_SITTER_BASH_SHADOW: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:135, on in the official 2.1.88 build. With it, parseCommandRaw parses even where TREE_SITTER_BASH is off (parser.ts:108), so a Bash hook's `if` condition matches the command's real subcommands (BashTool.tsx:663-681). The permission check only shadows the parse and keeps the legacy path authoritative for both audiences (bashPermissions.ts:1683-1740).",
    },
    FeatureSwitch {
        flag: FeatureFlag::TeamMem,
        cc_growthbook_name: "TEAMMEM",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:84`
        // `TEAMMEM: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:84, on in the official 2.1.88 build. It decides which team-memory code exists; most of it still waits on isTeamMemoryEnabled() (GrowthBook tengu_herring_clock, frozen false), but the write-time secret guard checks only the path (teamMemSecretGuard.ts:19-41), so Write and Edit refuse secrets bound for <autoMem>/team/ in every build.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ChicagoMcp,
        cc_growthbook_name: "CHICAGO_MCP",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:103`
        // `CHICAGO_MCP: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:103, on in the official 2.1.88 build. With it, \"computer-use\" is a reserved --mcp-config name (main.tsx:2292-2298) and a configured server of that name is a default-disabled built-in that needs enabledMcpServers (config.ts:1512-1533). Not ported: the startup injection of the server, which waits on getChicagoEnabled() (GrowthBook tengu_malort_pedway, off; main.tsx:2436-2450); the in-process Computer Use server that replaces a stdio \"computer-use\" server's command once a user enables it (client.ts:926-944, tool overrides :1983-1987), so the port runs the configured command there; addMcpConfig's reserved-name check (config.ts:641-648, its host unported); the --computer-use-mcp fast path (cli.tsx:92-101).",
    },
    FeatureSwitch {
        flag: FeatureFlag::WebBrowserTool,
        cc_growthbook_name: "WEB_BROWSER_TOOL",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:104`
        // `WEB_BROWSER_TOOL: isDev`, off in production.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:104, on only in a dev build. Where on, and Bun has a WebView, the Claude in Chrome auto-enable hint names the WebBrowser tool too (main.tsx:2380-2385). Not ported: the WebBrowser tool; the port has no Bun WebView, so the hint stays the plain one.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AgentTriggers,
        cc_growthbook_name: "AGENT_TRIGGERS",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:81`
        // `AGENT_TRIGGERS: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:81, on in the official 2.1.88 build. It is the outer layer of isKairosCronEnabled() (ScheduleCronTool/prompt.ts:36-46), which every cron reader asks (tool registration, REPL's useScheduledTasks, print's scheduler), and it lets in-process teammates use the cron tools (constants/tools.ts:85-87). It also registers the /loop bundled skill (skills/bundled/index.ts:47-55), which is not yet ported.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AgentTriggersRemote,
        cc_growthbook_name: "AGENT_TRIGGERS_REMOTE",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:82`
        // `AGENT_TRIGGERS_REMOTE: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:82, on in the official 2.1.88 build. It registers the schedule bundled skill (skills/bundled/index.ts:56-63), whose own isEnabled reads GrowthBook tengu_surreal_dali (table entry RemoteTrigger, off). The skill is left for the remote-trigger series.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BuildingClaudeApps,
        cc_growthbook_name: "BUILDING_CLAUDE_APPS",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:64`
        // `BUILDING_CLAUDE_APPS: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:64, on in the official 2.1.88 build. It registers the claude-api bundled skill (skills/bundled/index.ts:64-69).",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosDream,
        cc_growthbook_name: "KAIROS_DREAM",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:110`
        // `KAIROS_DREAM: isDev`, off in production.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:110 (isDev), off in production. With KAIROS it would register the dream bundled skill (skills/bundled/index.ts:35-40), a generated stub in 2.1.88.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ReviewArtifact,
        cc_growthbook_name: "REVIEW_ARTIFACT",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:85`
        // `REVIEW_ARTIFACT: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:85, off in the official 2.1.88 build. It would register the hunter bundled skill (skills/bundled/index.ts:41-46), a generated stub in 2.1.88.",
    },
    FeatureSwitch {
        flag: FeatureFlag::RunSkillGenerator,
        cc_growthbook_name: "RUN_SKILL_GENERATOR",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:75`
        // `RUN_SKILL_GENERATOR: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:75, off in the official 2.1.88 build. It would register the run-skill-generator bundled skill (skills/bundled/index.ts:73-78), a generated stub in 2.1.88.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Lodestone,
        cc_growthbook_name: "LODESTONE",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:113`
        // `LODESTONE: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:113, on in the official 2.1.88 build. The settings schema takes disableDeepLinkRegistration (settings/types.ts:808-817). The deep-link subsystem it also gates is not ported: --handle-uri (main.tsx:945) and the macOS URL branch (:962-972), the deep-link banner (:5151-5175), the terminal preference written to the global config on every interactive macOS start (interactiveHelpers.tsx:244-246, terminalPreference.ts:38-56; no GrowthBook gate), and protocol registration (backgroundHousekeeping.ts:39, behind GrowthBook tengu_lodestone_enabled, off). --prefill and the --deep-link-* options (main.tsx:1564-1592) are not LODESTONE's.",
    },
    FeatureSwitch {
        flag: FeatureFlag::McpRichOutput,
        cc_growthbook_name: "MCP_RICH_OUTPUT",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:60`
        // `MCP_RICH_OUTPUT: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:60, off in the official 2.1.88 build. Off, an MCP tool's input values show whole (MCPTool/UI.tsx:57-62) and its result goes through a plain OutputLine (:167-171, :189-193). On, inputs shorten to 80 characters outside verbose and MCPTextOutput unwraps dominant text payloads, flattens small JSON into key/value rows and linkifies URLs (:217-256).",
    },
    FeatureSwitch {
        flag: FeatureFlag::QuickSearch,
        cc_growthbook_name: "QUICK_SEARCH",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:71`
        // `QUICK_SEARCH: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:71, off in the official 2.1.88 build. On, ctrl/cmd+shift+f and ctrl/cmd+shift+p are default bindings (defaultBindings.ts:50-59) and PromptInput opens the Global Search and Quick Open dialogs on them (PromptInput.tsx:2199-2224, :2806-2827).",
    },
    FeatureSwitch {
        flag: FeatureFlag::Templates,
        cc_growthbook_name: "TEMPLATES",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:44`
        // `TEMPLATES: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:44, off in the official 2.1.88 build. On, templates/ joins the Claude config directories (markdownConfigLoader.ts:29-36), so @ suggestions list its files, and a CLAUDE_JOB_DIR under ~/.claude/jobs/ is writable without a prompt (permissions/filesystem.ts:1520-1551). The job classifier (query.ts:69, stopHooks.ts:45/:109) is not ported. cli/parse.rs reserves new/list/reply as a first argument only under it (cli.tsx:218-229); off, they are the prompt.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BgSessions,
        cc_growthbook_name: "BG_SESSIONS",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:43`
        // `BG_SESSIONS: false`.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:43, off in the official 2.1.88 build. On, cli.tsx:185-215 takes ps/logs/attach/kill as a first argument and --bg/--background anywhere (cli/parse.rs reserves them; the session registry handlers are unported). Off, the words are the prompt and the flags unknown options.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Daemon,
        cc_growthbook_name: "DAEMON",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:100`
        // `DAEMON: isDev`, off in production.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:100 (isDev), off in production. On, cli.tsx:109 and :171 take --daemon-worker and daemon as a first argument (cli/parse.rs reserves them; the supervisor is unported). Off, daemon is the prompt and --daemon-worker an unknown option.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ByocEnvironmentRunner,
        cc_growthbook_name: "BYOC_ENVIRONMENT_RUNNER",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:102`
        // `BYOC_ENVIRONMENT_RUNNER: isDev`, off in production.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:102 (isDev), off in production. On, cli.tsx:233 takes environment-runner as a first argument (cli/parse.rs reserves it; the runner is unported). Off, it is the prompt.",
    },
    FeatureSwitch {
        flag: FeatureFlag::SelfHostedRunner,
        cc_growthbook_name: "SELF_HOSTED_RUNNER",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:101`
        // `SELF_HOSTED_RUNNER: isDev`, off in production.
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:101 (isDev), off in production. On, cli.tsx:245 takes self-hosted-runner as a first argument (cli/parse.rs reserves it; the runner is unported). Off, it is the prompt.",
    },
    FeatureSwitch {
        flag: FeatureFlag::Ultrathink,
        cc_growthbook_name: "ULTRATHINK",
        // Build feature, not GrowthBook: SrcRef `scripts/build.ts:87`
        // `ULTRATHINK: true`.
        enabled: true,
        note: "Build feature: SrcRef scripts/build.ts:87, on in the official 2.1.88 build. With the tengu_turtle_carbon rollout, isUltrathinkEnabled() (thinking.ts:19-24): the ultrathink keyword is rainbow-highlighted in the prompt (PromptInput.tsx:954-967) and transcript (HighlightedThinkingText.tsx:44), raises a notification (PromptInput.tsx:1033-1045), and adds an ultrathink_effort attachment asking for high effort (attachments.ts:1446-1452). Its effort.ts:322 medium default is covered by the registered 2.1.198 effort policy.",
    },
    FeatureSwitch {
        flag: FeatureFlag::UltrathinkRollout,
        cc_growthbook_name: "tengu_turtle_carbon",
        enabled: true,
        note: "CC's own fallback is true (thinking.ts:23 getFeatureValue_CACHED_MAY_BE_STALE('tengu_turtle_carbon', true)).",
    },
    FeatureSwitch {
        flag: FeatureFlag::UltrareviewConfig,
        cc_growthbook_name: "tengu_review_bughunter_config",
        enabled: false,
        note: "CC's own fallback is null, so cfg?.enabled === true is false (ultrareviewEnabled.ts:8-14): /ultrareview is hidden and the prompt neither highlights the ultrareview keyword nor announces it (PromptInput.tsx:750-755, :984-994, :1060-1069).",
    },
    FeatureSwitch {
        flag: FeatureFlag::KairosBriefConfig,
        cc_growthbook_name: "tengu_kairos_brief_config",
        enabled: false,
        note: "DEFAULT_BRIEF_CONFIG has enable_slash_command: false (brief.ts:29-31), the value a malformed or absent config falls back to: /brief is not enabled.",
    },
    FeatureSwitch {
        flag: FeatureFlag::HiveEvidence,
        cc_growthbook_name: "tengu_hive_evidence",
        enabled: false,
        note: "TodoWrite verification-nudge gate; off until VERIFICATION_AGENT is enabled.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DestructiveCommandWarning,
        cc_growthbook_name: "tengu_destructive_command_warning",
        enabled: false,
        note: "Bash and PowerShell permission-dialog warning gate; source default is false.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ReadDedupKillswitch,
        cc_growthbook_name: "tengu_read_dedup_killswitch",
        enabled: false,
        note: "Official default false: unchanged same-range text/notebook Reads deduplicate.",
    },
    FeatureSwitch {
        flag: FeatureFlag::CompactLinePrefixKillswitch,
        cc_growthbook_name: "tengu_compact_line_prefix_killswitch",
        enabled: false,
        note: "Official default false: killswitch off keeps the compact line-number prefix format enabled for Read output and Edit prompt wording.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DynamicSkillDiscovery,
        cc_growthbook_name: "tengu_skill_dynamic_discovery",
        enabled: true,
        note: "Read-time nested .claude/skills discovery is locally available; remote cohort delivery is represented by this explicit source-controlled seam.",
    },
    FeatureSwitch {
        flag: FeatureFlag::BridgeMode,
        cc_growthbook_name: "BRIDGE_MODE",
        // CC ships BRIDGE_MODE on in production builds (SrcRef
        // `scripts/build.ts:42`).
        enabled: true,
        note: "Remote Control build gate mirrors CC production (on); pill/dialog reachability still requires the isBridgeEnabled entitlement and a replBridgeEnabled producer (absent in Cometix — no bridge transport). /config's remoteControlAtStartup row follows BRIDGE_MODE && isBridgeEnabled() (Settings/Config.tsx:1092).",
    },
    FeatureSwitch {
        flag: FeatureFlag::McpSkills,
        cc_growthbook_name: "MCP_SKILLS",
        // Build feature: SrcRef `scripts/build.ts:61` `MCP_SKILLS: false`
        // ("official 2.1.88: gated modules absent from its sourcemap").
        enabled: false,
        note: "Build feature: SrcRef scripts/build.ts:61, off in the official 2.1.88 build. Where on, CC fetches MCP skills from servers that support resources (`client.ts:2172-2176`, `fetchMcpSkillsForClient`) and lists `loadedFrom: 'mcp'` commands as skills. Plain MCP prompts are never skills. Cometix has no MCP skill producer (`mcpSkills.ts` is a stub), so the gated readers find nothing either way.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ExperimentalSkillSearch,
        cc_growthbook_name: "EXPERIMENTAL_SKILL_SEARCH",
        enabled: false,
        note: "Build-gated skill-search subsystem is unavailable; bundled/MCP listing filtering remains wired behind the explicit seam.",
    },
    FeatureSwitch {
        flag: FeatureFlag::UdsInbox,
        cc_growthbook_name: "UDS_INBOX",
        enabled: false,
        note: "Cross-session peer addressing (uds:/bridge: targets, ListPeers, peer transports) is unported; SendMessage keeps the official bypass-immune bridge consent gate wired behind this switch so enabling the transport cannot silently skip it.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PersistThresholdOverrides,
        cc_growthbook_name: "tengu_satin_quoll",
        enabled: false,
        note: "Official default is an empty override map, so the MCP output cap falls through to the hardcoded default; the switch stays off because Cometix has no source-controlled per-tool override payload.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AutoModeConfig,
        cc_growthbook_name: "tengu_auto_mode_config",
        enabled: false,
        note: "Official default is an empty config object; off keeps the auto-mode allowModels override absent so model eligibility comes from the ported denylist/allowlist rules alone.",
    },
    FeatureSwitch {
        flag: FeatureFlag::StrictToolSchemas,
        cc_growthbook_name: "tengu_tool_pear",
        enabled: false,
        note: "Statsig gate with no local cohort resolves to false: tool schemas ship without `strict` and the structured-outputs beta header stays off, matching the uncached upstream default.",
    },
    FeatureSwitch {
        flag: FeatureFlag::FineGrainedToolStreaming,
        cc_growthbook_name: "tengu_fgts",
        enabled: false,
        note: "Official default false; eager_input_streaming still opts in through CLAUDE_CODE_ENABLE_FINE_GRAINED_TOOL_STREAMING on first-party Anthropic base URLs.",
    },
    FeatureSwitch {
        flag: FeatureFlag::FileReadLimitsOverride,
        cc_growthbook_name: "tengu_amber_wren",
        enabled: false,
        note: "Official default is an empty override map, so Read keeps MAX_OUTPUT_SIZE / DEFAULT_MAX_OUTPUT_TOKENS; CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS still overrides the token cap.",
    },
    FeatureSwitch {
        flag: FeatureFlag::RemoteControlEntitlement,
        cc_growthbook_name: "tengu_ccr_bridge",
        enabled: false,
        note: "Official default false; the per-account Remote Control entitlement cannot be resolved without the GrowthBook runtime, so the bridge stays unreachable even for claude.ai subscribers.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ToolResultContentReplacement,
        cc_growthbook_name: "tengu_hawthorn_steeple",
        enabled: false,
        note: "Official default false: provisionContentReplacementState returns None, so the aggregate per-message budget pass never runs and tool results are delivered unreplaced.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PerMessageBudgetLimitOverride,
        cc_growthbook_name: "tengu_hawthorn_window",
        enabled: false,
        note: "Official default is null, so the per-message aggregate budget stays at MAX_TOOL_RESULTS_PER_MESSAGE_CHARS; the switch stays off because Cometix has no source-controlled window payload.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AttributionHeader,
        cc_growthbook_name: "tengu_attribution_header",
        enabled: true,
        note: "Official fallback is true (constants/system.ts:56 getFeatureValue_CACHED_MAY_BE_STALE('tengu_attribution_header', true)). Production still stays off because CLAUDE_CODE_ATTRIBUTION_HEADER defaults to 0; flip this switch to kill the header even when the env is enabled.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PromptCache1hConfig,
        cc_growthbook_name: "tengu_prompt_cache_1h_config",
        enabled: false,
        note: "Official default is an empty config object. @cometix offset: first-party 1h master switch (default off). The query-source allowlist is settings.json promptCache1h.allowlist, not GrowthBook.",
    },
    FeatureSwitch {
        flag: FeatureFlag::RemoteGitDiff,
        cc_growthbook_name: "tengu_quartz_lantern",
        enabled: false,
        note: "Official default false; Write/Edit skip the single-file git diff attachment even when CLAUDE_CODE_REMOTE is truthy.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PromptSuggestion,
        cc_growthbook_name: "tengu_chomp_inflection",
        enabled: false,
        note: "Official default false; CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION still opts in explicitly and the settings toggle stays hidden without it.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TerminalSidebar,
        cc_growthbook_name: "tengu_terminal_sidebar",
        enabled: false,
        note: "Official default false; /config hides the Show status in terminal tab row.",
    },
    FeatureSwitch {
        flag: FeatureFlag::ChannelAllowlistLedger,
        cc_growthbook_name: "tengu_harbor_ledger",
        enabled: false,
        note: "Official default is an empty ledger, so no plugin channel is allowlisted; the org policy allowedChannelPlugins list remains the source-controlled way to approve channels.",
    },
    FeatureSwitch {
        flag: FeatureFlag::TeamMemory,
        cc_growthbook_name: "tengu_herring_clock",
        enabled: false,
        note: "Official default false; team-memory paths stay unrecognized and the auto-memory setting alone cannot enable them.",
    },
    FeatureSwitch {
        flag: FeatureFlag::SkipProjectLevelMemory,
        cc_growthbook_name: "tengu_paper_halyard",
        enabled: false,
        note: "Official default false; CLAUDE.md, CLAUDE.local.md and the project's rules reach the model.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PluginHintRecommendation,
        cc_growthbook_name: "tengu_lapis_finch",
        enabled: false,
        note: "Official default false; Bash/PowerShell plugin hints are stripped without ever reaching the startup recommendation dialog.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DesktopUpsell,
        cc_growthbook_name: "tengu_desktop_upsell",
        enabled: false,
        note: "Official default disables both the shortcut tip and the startup dialog, so the desktop handoff upsell never renders.",
    },
    FeatureSwitch {
        flag: FeatureFlag::EmergencyTip,
        cc_growthbook_name: "tengu-top-of-feed-tip",
        enabled: false,
        note: "Official default is an empty tip, so LogoV2 renders no top-of-feed notice; the dynamic config is the only upstream producer and Cometix has no source-controlled tip payload.",
    },
    FeatureSwitch {
        flag: FeatureFlag::IronGateClosed,
        cc_growthbook_name: "tengu_iron_gate_closed",
        enabled: true,
        note: "Official default true: an unavailable auto-mode classifier denies with retry guidance (fail closed) instead of falling back to the untouched ask result.",
    },
    FeatureSwitch {
        flag: FeatureFlag::MemoryCorrectionHint,
        cc_growthbook_name: "tengu_amber_prism",
        enabled: false,
        note: "CC's own fallback is false (utils/messages.ts:188 getFeatureValue_CACHED_MAY_BE_STALE('tengu_amber_prism', false)), so rejection/cancellation copy carries no memory hint unless this switch is flipped.",
    },
    FeatureSwitch {
        flag: FeatureFlag::AutoDream,
        cc_growthbook_name: "tengu_onyx_plover",
        enabled: false,
        note: "CC's fallback is null (services/autoDream/config.ts:16-19), whose `enabled` is not true, so auto-dream is off unless the autoDreamEnabled setting turns it on.",
    },
    FeatureSwitch {
        flag: FeatureFlag::WorkflowsEnabled,
        cc_growthbook_name: "tengu_workflows_enabled",
        enabled: false,
        note: "Official GrowthBook fallback is true. The Workflow tool is not ported, so this source-controlled switch stays off; isDynamicWorkflowsEnabled / isUltracodeAvailable follow it.",
    },
    FeatureSwitch {
        flag: FeatureFlag::DisableKeepaliveOnEconnreset,
        cc_growthbook_name: "tengu_disable_keepalive_on_econnreset",
        enabled: false,
        note: "CC's own fallback is false (withRetry.ts:220-223 getFeatureValue_CACHED_MAY_BE_STALE(..., false)): a stale ECONNRESET/EPIPE connection does not call disableKeepAlive unless this switch is flipped.",
    },
    FeatureSwitch {
        flag: FeatureFlag::PebbleLeafPrune,
        cc_growthbook_name: "tengu_pebble_leaf_prune",
        enabled: false,
        note: "CC's own fallback is false (sessionStorage.ts:3731): a transcript's leaves are the nearest user/assistant ancestors of its terminal messages, without skipping those that have a user/assistant child.",
    },
];

pub fn feature_enabled(flag: FeatureFlag) -> bool {
    #[cfg(test)]
    if let Some(enabled) = crate::utils::test_env::feature_override(flag) {
        return enabled;
    }
    FEATURE_SWITCHES
        .iter()
        .find(|switch| switch.flag == flag)
        .is_some_and(|switch| switch.enabled)
}

pub fn feature_switch_by_growthbook_name(name: &str) -> Option<&'static FeatureSwitch> {
    FEATURE_SWITCHES
        .iter()
        .find(|switch| switch.cc_growthbook_name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardcoded_feature_switch_table_covers_known_growthbook_gates() {
        let names = FEATURE_SWITCHES
            .iter()
            .map(|switch| switch.cc_growthbook_name)
            .collect::<std::collections::BTreeSet<_>>();

        for expected in [
            "tengu_immediate_model_command",
            "tengu_keybinding_customization_release",
            "tengu_amber_flint",
            "tengu_amber_quartz_disabled",
            "tengu_harbor",
            "tengu_harbor_permissions",
            "tengu_kairos_cron",
            "tengu_kairos_cron_durable",
            "tengu_slate_heron",
            "tengu_surreal_dali",
            "tengu_glacier_2xr",
            "tengu_toolref_defer_j8m",
            "tengu_streaming_tool_execution2",
            "tengu_scratch",
            "tengu_moth_copse",
            "tengu_coral_fern",
            "tengu_otk_slot_v1",
            "tengu_plum_vx3",
            "tengu_skill_dynamic_discovery",
            "tengu_iron_gate_closed",
            "tengu_attribution_header",
            "tengu_workflows_enabled",
            "NEW_INIT",
            "BREAK_CACHE_COMMAND",
            "COORDINATOR_MODE",
            "PROACTIVE",
            "KAIROS",
            "BRIDGE_MODE",
            "MCP_SKILLS",
            "EXPERIMENTAL_SKILL_SEARCH",
            "AGENT_MEMORY_SNAPSHOT",
            "TOKEN_BUDGET",
            "UNATTENDED_RETRY",
            "CACHED_MICROCOMPACT",
            "CONTEXT_COLLAPSE",
            "SKIP_DETECTION_WHEN_AUTOUPDATES_DISABLED",
            "HISTORY_SNIP",
            "TREE_SITTER_BASH",
            "TREE_SITTER_BASH_SHADOW",
            "TEAMMEM",
            "CHICAGO_MCP",
            "AGENT_TRIGGERS",
            "AGENT_TRIGGERS_REMOTE",
            "BUILDING_CLAUDE_APPS",
            "KAIROS_DREAM",
            "REVIEW_ARTIFACT",
            "RUN_SKILL_GENERATOR",
            "LODESTONE",
            "MCP_RICH_OUTPUT",
            "QUICK_SEARCH",
            "TEMPLATES",
            "BG_SESSIONS",
            "DAEMON",
            "BYOC_ENVIRONMENT_RUNNER",
            "SELF_HOSTED_RUNNER",
            "ULTRATHINK",
            "tengu_turtle_carbon",
            "tengu_review_bughunter_config",
            "tengu_kairos_brief_config",
        ] {
            assert!(names.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn growthbook_name_lookup_reads_source_controlled_switches_only() {
        let switch = feature_switch_by_growthbook_name("tengu_amber_flint")
            .expect("agent swarms switch should exist");
        assert_eq!(switch.flag, FeatureFlag::AgentSwarmsExternalKillswitch);
        assert!(feature_enabled(FeatureFlag::AgentSwarmsExternalKillswitch));
        assert!(!feature_enabled(FeatureFlag::VoiceModeDisabledKillswitch));
        assert!(!feature_enabled(FeatureFlag::ChannelsEnabled));
        assert!(!feature_enabled(FeatureFlag::ChannelPermissionRelay));
        assert!(!feature_enabled(FeatureFlag::ImmediateModelCommand));
    }

    /// Every switch named after a build feature (an upper-case `build.ts`
    /// key, not a `tengu_*` gate) carries the official production value.
    /// The expected values are generated from SrcRef `scripts/build.ts`
    /// `FEATURE_FLAGS` with `isDev` false by
    /// `tests/fixtures/oracles/generators/build_features_oracle.mjs`; an entry
    /// that differs must be a registered deviation listed here, and a name
    /// `build.ts` does not have is a typo. Build features decided outside
    /// this table are not covered: the `voice_mode` Cargo feature,
    /// `NATIVE_CLIENT_ATTESTATION` (on in `build.ts:118`; Cometix sends no
    /// `cch=` placeholder, `constants/system.rs`) and module-local constants.
    #[test]
    fn build_feature_switches_match_the_official_production_build() {
        const REGISTERED_DEVIATIONS: &[(&str, &str)] = &[(
            "KAIROS_CHANNELS",
            "on in the official build; off until the channels feature is ported",
        )];
        let oracle: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/oracles/build-features-2.1.88/production.json"
        ))
        .expect("build feature oracle is JSON");
        let production = oracle["features"]
            .as_array()
            .expect("oracle lists its features")
            .iter()
            .map(|feature| {
                (
                    feature["name"].as_str().expect("feature name"),
                    (
                        feature["production"].as_bool(),
                        feature["line"].as_u64().expect("feature line"),
                    ),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        let is_build_feature_name = |name: &str| {
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        };
        let mut checked = 0usize;
        let mut mismatches = Vec::new();
        for switch in FEATURE_SWITCHES
            .iter()
            .filter(|switch| is_build_feature_name(switch.cc_growthbook_name))
        {
            checked += 1;
            let name = switch.cc_growthbook_name;
            let Some(&(official, line)) = production.get(name) else {
                mismatches.push(format!("{name} is not a scripts/build.ts feature"));
                continue;
            };
            let Some(official) = official else {
                mismatches.push(format!(
                    "{name} (build.ts:{line}) depends on the build platform"
                ));
                continue;
            };
            let registered = REGISTERED_DEVIATIONS
                .iter()
                .any(|(deviation, _)| *deviation == name);
            match (switch.enabled == official, registered) {
                (true, false) | (false, true) => {}
                (false, false) => mismatches.push(format!(
                    "{name} is {} here, {official} in build.ts:{line}",
                    switch.enabled
                )),
                (true, true) => mismatches.push(format!(
                    "{name} is listed as a deviation but matches build.ts:{line}"
                )),
            }
        }
        for (name, reason) in REGISTERED_DEVIATIONS {
            assert!(
                FEATURE_SWITCHES
                    .iter()
                    .any(|switch| switch.cc_growthbook_name == *name),
                "deviation {name} names no switch"
            );
            assert!(!reason.is_empty(), "deviation {name} records no reason");
        }
        assert!(checked > 0, "no build-feature switch was compared");
        assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    }
}
