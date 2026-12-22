//! Headless/SDK query engine.
//!
//! Maps to CC `QueryEngine.ts:130-1295`. This module owns the stateful `QueryEngine`
//! abstraction and its `submitMessage`/`interrupt`/history/context boundary.
//! CLI structured-I/O parsing and control dispatch remain in `cli/print.rs`.

use crate::cli::CliConfig;
use crate::query::QueryEvent;
use crate::types::message::{AssistantContent, Message};
use crate::utils::process_env::JsTruthy;
use crate::utils::process_user_input::PromptValue;
use crate::utils::process_user_input::process_slash_command::{self, SlashCommandAction};
use crate::utils::string_utils::{js_parse_int, js_string_to_number};
use std::sync::Arc;

/// Initial history/state supplied by `cli/print.ts` resume/fork loading.
pub(crate) struct QueryEngineResumeSeed {
    history: Vec<Message>,
    processed: Option<crate::utils::session_restore::ProcessedResume>,
}

impl QueryEngineResumeSeed {
    pub(crate) fn new(
        history: Vec<Message>,
        processed: Option<crate::utils::session_restore::ProcessedResume>,
    ) -> Self {
        Self { history, processed }
    }

    #[cfg(test)]
    pub(crate) fn processed(&self) -> Option<&crate::utils::session_restore::ProcessedResume> {
        self.processed.as_ref()
    }

    /// CC `loadInitialMessages`'s `turnInterruptionState` (`print.ts:4887-4891`).
    pub(crate) fn turn_interruption_state(
        &self,
    ) -> Option<&crate::utils::conversation::TurnInterruptionState> {
        self.processed.as_ref().and_then(|processed| {
            processed
                .resume_restore_stores
                .turn_interruption_state
                .as_ref()
        })
    }
}

/// CC `submitMessage`'s `options` (`QueryEngine.ts:209-212`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QueryEngineReplayInput {
    pub(crate) uuid: Option<String>,
    /// CC `options.isMeta` (`QueryEngine.ts:426`): a system-generated prompt
    /// (print's scheduled tasks, `print.ts:2154`) is a meta user message —
    /// hidden in the transcript, not acknowledged, not checkpointed.
    pub(crate) is_meta: bool,
}

#[derive(Clone, Default)]
struct QueryEngineOverrides {
    system_prompt: Option<String>,
    append_system_prompt: Option<String>,
    model: Option<String>,
    /// CC `options.thinkingConfig` in `print.ts`. `None`: still the launch
    /// value (`main.tsx:3515-3541`, resolved by [`resolve_thinking`]);
    /// `Some(value)`: what a `set_max_thinking_tokens` control request left
    /// (`print.ts:2945-2955`), `Some(None)` being its `null` → `undefined`.
    thinking: Option<Option<crate::utils::thinking::ThinkingConfig>>,
    mcp_state: Option<crate::state::app_state_store::McpState>,
    read_state_seeds: Vec<crate::utils::query_helpers::ReadFileStateEntry>,
    /// CC print's `currentCommands` (`print.ts:1750`): the launch's headless
    /// commands with the MCP commands present at the start
    /// (`print.ts:867`). Each ask adds the app state's MCP commands to it.
    commands: Arc<Vec<crate::commands::Command>>,
    /// The launch's tool permission context, resolved before the input was
    /// read (`main.tsx:2566-2634`), which the headless initial state takes
    /// (`:3701-3731`). `None` resolves it when the store is made.
    launch_permission: Option<crate::main::ResolvedPermissionLaunch>,
}

/// L1 transport: CC async-generator `yield SDKMessage` ≙ ordered sink calls
/// consumed immediately by `cli/print.rs`; query state and stdout ownership
/// remain separated.
pub(crate) type QueryEngineOutputSink = Arc<dyn Fn(serde_json::Value) + Send + Sync>;
#[derive(Default)]
struct ActiveQueryState {
    abort_controller: Option<crate::tool::AbortController>,
    /// User lines the stdin reader has read and print's loop has not taken
    /// yet (Rust-only: the reader runs ahead of the loop on its own thread).
    queued_users: usize,
    starting_query: bool,
    /// An abort for the ask that has not made its controller yet: `Some(None)`
    /// a plain one, `Some(Some(reason))` one with a reason.
    pending_abort: Option<Option<String>>,
}

type SharedActiveQueryState = Arc<std::sync::Mutex<ActiveQueryState>>;

/// Cloneable stdin-side interrupt/queue handle.
#[derive(Clone)]
pub(crate) struct QueryEngineControl {
    state: SharedActiveQueryState,
}

impl QueryEngineControl {
    /// The reader read a user line.
    pub(crate) fn queue_user(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_users += 1;
    }

    /// Print's loop took a user line the reader counted — queued as a
    /// command or acknowledged as a duplicate. What happens to the command
    /// after that is the command queue's: a turn may take it as an
    /// attachment, a drain may merge it with others.
    pub(crate) fn take_queued_user(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.queued_users = state.queued_users.saturating_sub(1);
    }

    /// The user lines counted and not taken yet.
    #[cfg(test)]
    pub(crate) fn queued_users_for_test(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_users
    }

    /// The reason the running ask was aborted with, if it was.
    #[cfg(test)]
    pub(crate) fn abort_reason_for_test(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .abort_controller
            .as_ref()
            .and_then(crate::tool::AbortController::reason)
    }

    fn begin_user(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .starting_query = true;
    }

    /// CC print's `'now'` subscription (`print.ts:1858-1863`):
    /// `abortController.abort('interrupt')` — print's controller, made before
    /// the ask starts (`:2133`). An ask that has not made its controller yet
    /// takes the abort when it does; between asks the controller is a
    /// finished one, so nothing happens.
    pub(crate) fn abort_with_reason(&self, reason: &str) {
        let abort = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let abort = state.abort_controller.clone();
            if abort.is_none() && state.starting_query && state.pending_abort.is_none() {
                state.pending_abort = Some(Some(reason.to_string()));
            }
            abort
        };
        if let Some(abort) = abort {
            abort.abort_with_reason(reason);
        }
    }

    /// Rust control-handle projection of CC `QueryEngine.ts:1158-1160` `interrupt()`.
    pub(crate) fn interrupt(&self) {
        let abort = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let abort = state.abort_controller.clone();
            if abort.is_none()
                && (state.queued_users > 0 || state.starting_query)
                && state.pending_abort.is_none()
            {
                state.pending_abort = Some(None);
            }
            abort
        };
        if let Some(abort) = abort {
            abort.abort();
        }
    }

    fn reset_after_query(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.abort_controller = None;
        state.starting_query = false;
        state.pending_abort = None;
    }
}

/// An abort that came before the ask made its controller, applied to it:
/// the first one wins, as a second `abort()` on a controller does nothing.
fn apply_pending_abort(controller: &crate::tool::AbortController, pending: Option<Option<String>>) {
    match pending {
        Some(Some(reason)) => controller.abort_with_reason(reason),
        Some(None) => controller.abort(),
        None => {}
    }
}

/// Maps to CC `QueryEngine.ts:130-183` `QueryEngineConfig`.
pub(crate) struct QueryEngineConfig {
    pub(crate) cli_config: CliConfig,
    pub(crate) schema: Option<serde_json::Value>,
    pub(crate) resume_seed: Option<QueryEngineResumeSeed>,
    pub(crate) mcp_state: Option<crate::state::app_state_store::McpState>,
    pub(crate) output_sink: Option<QueryEngineOutputSink>,
    /// Maps to: CC `QueryEngineConfig.canUseTool` (`QueryEngine.ts:136`),
    /// print's `getCanUseToolFn(...)` (`print.ts:4267-4334`). Unset runs its
    /// bare form (`wrapped_can_use_tool`).
    pub(crate) can_use_tool: crate::tool::CanUseToolCallback,
    /// Maps to: CC `QueryEngineConfig.handleElicitation` (QueryEngine.ts:153)
    /// — the print/SDK elicitation forwarding leg carried onto the tool-use
    /// context.
    pub(crate) handle_elicitation: crate::tool::HandleElicitationCallback,
    /// Maps to: CC `QueryEngineConfig.userSpecifiedModel` (QueryEngine.ts:143):
    /// print's `activeUserSpecifiedModel`, first the launch `effectiveModel`
    /// (`print.ts:1220`).
    pub(crate) user_specified_model: Option<String>,
    /// The `commands` `runHeadlessStreaming` starts with (`print.ts:867`).
    pub(crate) commands: Arc<Vec<crate::commands::Command>>,
    /// The launch's tool permission context
    /// ([`crate::main::resolve_permission_launch`]), for the headless
    /// initial state (`main.tsx:3701-3731`).
    pub(crate) launch_permission: Option<crate::main::ResolvedPermissionLaunch>,
}

/// Maps to CC `QueryEngine.ts:184-1183` `QueryEngine`.
pub(crate) struct QueryEngine {
    config: CliConfig,
    /// The argv `--json-schema` value (CC `options.jsonSchema`).
    schema: Option<serde_json::Value>,
    /// The init-control `jsonSchema` (CC `setInitJsonSchema`,
    /// print.ts:4450-4452 — stored only when truthy, no validation). The two
    /// slots have different winners at the two CC use sites: tool creation
    /// prefers argv (print.ts:1493 `initJsonSchema && !options.jsonSchema`),
    /// the engine-level jsonSchema option prefers init (print.ts:2166
    /// `getInitJsonSchema() ?? options.jsonSchema`).
    init_schema: Option<serde_json::Value>,
    overrides: QueryEngineOverrides,
    /// CC QueryEngineConfig.getAppState/setAppState refer to the print-owned
    /// store (main.tsx:3728-3731), independently of any submit's outcome.
    app_store: Option<crate::state::store::AppStore>,
    /// CC print's `mutableMessages` (`print.ts:1145`), handed to every `ask`
    /// (`:2167`) and adopted by reference as the engine's `mutableMessages`
    /// (`QueryEngine.ts:202`). Submits push into it in place, so a submit
    /// that fails part-way keeps what it had added, as CC's array does.
    mutable_messages: Vec<Message>,
    /// The read-file cache print keeps across asks (`print.ts:1151`,
    /// `:2168-2180`) and each ask's engine holds (`QueryEngine.ts:191`,
    /// `:205`): every ask's context is handed this object, which its tools and
    /// compaction change in place. Everything else an ask's context holds is
    /// built afresh for it (`QueryEngine.ts:335-395`, `:504-526`), as CC's new
    /// engine per ask does (`:1249`).
    read_file_state: crate::tool::SharedFileStateCache,
    /// What `loadConversationForResume` restored besides the messages,
    /// applied by the first submit.
    resume: Option<crate::utils::session_restore::ProcessedResume>,
    output_sink: Option<QueryEngineOutputSink>,
    can_use_tool: crate::tool::CanUseToolCallback,
    handle_elicitation: crate::tool::HandleElicitationCallback,
    session_start_completed: bool,
    /// CC `QueryEngineConfig.orphanedPermission` (`QueryEngine.ts:157`),
    /// handled at most once per engine (`hasHandledOrphanedPermission`,
    /// `:190`, `:397-408`). Print builds an engine per ask (`:1249`), so it
    /// is the ask's; the port's engine lives across asks, so [`ask`] sets it
    /// and the submit takes it.
    orphaned_permission: Option<crate::utils::message_queue_manager::OrphanedPermission>,
    /// The context the last ask built, for tests to read what it held.
    #[cfg(test)]
    ask_context: Option<crate::tool::ToolUseContext>,
    control: QueryEngineControl,
    /// The dynamic-skills generation the command table reflects, for CC
    /// print's skill change subscription (`print.ts:1823-1829`); `None` when
    /// nothing subscribes — bare mode skips `skillChangeDetector.initialize`
    /// (`main.tsx:651-661`, `:690-692`).
    commands_generation: Option<u64>,
    /// The same subscription's count of the detector's own changes — a
    /// skill file edited, added or removed — and the count the command table
    /// reflects; `None` in bare mode with the generation above.
    skill_changes: Option<(Arc<std::sync::atomic::AtomicU64>, u64)>,
}

impl QueryEngine {
    pub(crate) fn new(config: QueryEngineConfig) -> Self {
        let state = SharedActiveQueryState::default();
        let (mutable_messages, resume) = match config.resume_seed {
            Some(QueryEngineResumeSeed { history, processed }) => (history, processed),
            None => (Vec::new(), None),
        };
        Self {
            overrides: QueryEngineOverrides {
                mcp_state: config.mcp_state,
                model: config.user_specified_model,
                commands: config.commands,
                launch_permission: config.launch_permission,
                ..QueryEngineOverrides::default()
            },
            config: config.cli_config,
            schema: config.schema,
            init_schema: None,
            app_store: None,
            mutable_messages,
            // CC `print.ts:1147-1155`: seeded from what the loaded transcript
            // read, before any ask.
            read_file_state: crate::tool::SharedFileStateCache::from_entries(
                resume
                    .as_ref()
                    .map(|processed| processed.resume_restore_stores.read_file_state.clone())
                    .unwrap_or_default(),
            ),
            resume,
            output_sink: config.output_sink,
            can_use_tool: config.can_use_tool,
            handle_elicitation: config.handle_elicitation,
            session_start_completed: false,
            orphaned_permission: None,
            #[cfg(test)]
            ask_context: None,
            control: QueryEngineControl { state },
            commands_generation: (!crate::utils::env_utils::is_bare_mode())
                .then(crate::skills::load_skills_dir::dynamic_skills_generation),
            skill_changes: (!crate::utils::env_utils::is_bare_mode()).then(|| {
                let changes = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let counter = changes.clone();
                // Kept for the process, as CC keeps `unsubscribeSkillChanges`
                // until the session ends.
                let _ = crate::utils::skills::skill_change_detector::subscribe(move || {
                    counter.fetch_add(1, std::sync::atomic::Ordering::Release);
                });
                (changes, 0)
            }),
        }
    }

    pub(crate) fn output_sink(
        emit: impl Fn(serde_json::Value) + Send + Sync + 'static,
    ) -> QueryEngineOutputSink {
        Arc::new(emit)
    }

    pub(crate) fn control_handle(&self) -> QueryEngineControl {
        self.control.clone()
    }

    /// The launch's command table (`print.ts:867`), which the SDK
    /// `initialize` response lists (`:4453-4460`).
    pub(crate) fn commands(&self) -> &Arc<Vec<crate::commands::Command>> {
        &self.overrides.commands
    }

    /// Maps to CC `QueryEngine.ts:209-1156` `QueryEngine.submitMessage()`.
    /// `prompt` is a string or blocks (`string | ContentBlockParam[]`); a
    /// `String` is the string.
    pub(crate) async fn submit_message(
        &mut self,
        prompt: impl Into<crate::utils::process_user_input::PromptValue>,
        replay_input: Option<QueryEngineReplayInput>,
    ) -> Result<(), String> {
        let prompt = prompt.into();
        self.control.begin_user();
        self.refresh_commands_on_skill_change().await;
        let (tool_schema, tool_schema_from_init) = self.tool_schema();
        let tool_schema = tool_schema.cloned();
        let engine_schema = self.schema().cloned();
        // The history is pushed into `mutable_messages` in place, and the
        // resume state leaves its slot only where `run_query` consumes it, so
        // no failed submit drops either.
        let result = run_query(QueryRunInput {
            config: &self.config,
            prompt,
            tool_schema,
            tool_schema_from_init,
            engine_schema,
            app_store: &mut self.app_store,
            messages: &mut self.mutable_messages,
            read_file_state: &self.read_file_state,
            resume: &mut self.resume,
            replay_input,
            run_session_start_hooks: !self.session_start_completed,
            #[cfg(test)]
            ask_context: &mut self.ask_context,
            overrides: &self.overrides,
            active_abort: Some(&self.control.state),
            output_sink: self.output_sink.as_ref(),
            can_use_tool: self.can_use_tool.clone(),
            handle_elicitation: self.handle_elicitation.clone(),
            orphaned_permission: self.orphaned_permission.take(),
        })
        .await;
        self.session_start_completed = true;
        // CC `ask`'s finally (`QueryEngine.ts:1290-1294`) hands the engine's
        // read-file state to print's `setReadFileCache` (`print.ts:2172-2180`),
        // which applies each pending seed that is newer and clears them, even
        // when the ask threw.
        for seed in self.overrides.read_state_seeds.drain(..) {
            apply_read_state_seed(&self.read_file_state, seed);
        }
        self.control.reset_after_query();
        result
    }

    /// CC print's skill change subscription (`print.ts:1823-1829`): when
    /// dynamic skills load (`skillChangeDetector.ts:92-100`), the command
    /// table becomes a fresh `getCommands(cwd())` — unfiltered, unlike the
    /// launch table — and so it does when the detector's watch sees a skill
    /// file change (`:104-140`). CC swaps it from a promise callback between
    /// asks; the port reads the dynamic-skills generation and the
    /// subscription's change count when the next ask starts.
    async fn refresh_commands_on_skill_change(&mut self) {
        let Some(seen) = self.commands_generation else {
            return;
        };
        let generation = crate::skills::load_skills_dir::dynamic_skills_generation();
        let changes = self
            .skill_changes
            .as_ref()
            .map(|(counter, seen)| (counter.load(std::sync::atomic::Ordering::Acquire), *seen));
        if generation == seen && changes.is_none_or(|(now, seen)| now == seen) {
            return;
        }
        self.commands_generation = Some(generation);
        if let (Some((_, seen)), Some((now, _))) = (self.skill_changes.as_mut(), changes) {
            *seen = now;
        }
        crate::commands::clear_commands_cache();
        let Ok(cwd) = std::env::current_dir() else {
            return;
        };
        // A4: command loading awaits the plugin readers on this executor.
        if let Ok(commands) =
            tokio::task::spawn_blocking(move || crate::commands::get_commands(&cwd)).await
        {
            self.overrides.commands = Arc::new(commands);
        }
    }

    /// Maps to CC `QueryEngine.ts:1158-1160` `QueryEngine.interrupt()`.
    // CC public API (QueryEngine.ts:1158-1172); CC has no internal caller either.
    #[allow(dead_code)]
    pub(crate) fn interrupt(&self) {
        self.control.interrupt();
    }

    /// Maps to CC `QueryEngine.ts:1162-1164` `QueryEngine.getMessages()`;
    /// print reads the same array as its `mutableMessages` (the prompt
    /// suggestion's, `print.ts:2302`).
    pub(crate) fn get_messages(&self) -> &[Message] {
        &self.mutable_messages
    }

    pub(crate) fn push_history(&mut self, message: Message) {
        self.mutable_messages.push(message);
    }

    /// Maps to: CC `print.ts:4875-4885` `removeInterruptedMessage`, on print's
    /// `mutableMessages`: the interrupted user message and the sentinel right
    /// after it leave together (`splice(idx, 2)`).
    pub(crate) fn remove_interrupted_message(&mut self, uuid: &str) {
        if let Some(index) = self
            .mutable_messages
            .iter()
            .position(|message| message.uuid() == uuid)
        {
            let end = (index + 2).min(self.mutable_messages.len());
            self.mutable_messages.drain(index..end);
        }
    }

    /// Maps to CC `QueryEngine.ts:1166-1168` `QueryEngine.getReadFileState()`.
    // CC public API (QueryEngine.ts:1158-1172); CC has no internal caller either.
    #[allow(dead_code)]
    pub(crate) fn get_read_file_state(
        &self,
    ) -> Vec<crate::utils::query_helpers::ReadFileStateEntry> {
        self.read_file_state.snapshot()
    }

    /// Maps to CC `QueryEngine.ts:1170-1172` `QueryEngine.getSessionId()`.
    // CC public API (QueryEngine.ts:1158-1172); CC has no internal caller either.
    #[allow(dead_code)]
    pub(crate) fn get_session_id(&self) -> String {
        crate::bootstrap::state::get_session_id()
    }

    /// The engine-effective schema — CC print.ts:2166
    /// `getInitJsonSchema() ?? options.jsonSchema` (init wins, argv falls
    /// back, falsy or not). Its truthiness is `structured_required`.
    pub(crate) fn schema(&self) -> Option<&serde_json::Value> {
        self.init_schema.as_ref().or(self.schema.as_ref())
    }

    /// The tool-creation schema and whether it is the init-control one: the
    /// argv schema when truthy (main.tsx:2779 `if (jsonSchema)`), else the
    /// init-control schema — print.ts:1493 `initJsonSchema &&
    /// !options.jsonSchema`, the stored init schema being truthy already.
    fn tool_schema(&self) -> (Option<&serde_json::Value>, bool) {
        match self.schema.as_ref() {
            Some(schema) if crate::utils::zod::js_to_boolean(schema) => (Some(schema), false),
            _ => (self.init_schema.as_ref(), self.init_schema.is_some()),
        }
    }

    /// Maps to: CC `bootstrap/state.ts:1411-1413` `setInitJsonSchema`, which
    /// the initialize request calls only for a truthy `jsonSchema`
    /// (print.ts:4450-4452; the caller checks), unvalidated. Its tool is
    /// created at print.ts:1494-1497; an invalid schema leaves it silently
    /// absent.
    pub(crate) fn set_init_schema(&mut self, schema: serde_json::Value) {
        debug_assert!(crate::utils::zod::js_to_boolean(&schema));
        self.init_schema = Some(schema);
    }

    /// CC print's `options.agent`: the `--agent` flag only (`main.tsx:3962`),
    /// not the settings agent.
    pub(crate) fn agent(&self) -> Option<&str> {
        self.config.agent.as_deref()
    }

    pub(crate) fn set_system_prompt(&mut self, prompt: String) {
        self.overrides.system_prompt = Some(prompt);
    }

    pub(crate) fn set_append_system_prompt(&mut self, prompt: String) {
        self.overrides.append_system_prompt = Some(prompt);
    }

    /// Maps to CC `QueryEngine.ts:1174-1176` `QueryEngine.setModel()`, which
    /// sets `config.userSpecifiedModel`. Print keeps that value as
    /// `activeUserSpecifiedModel` and passes it to every `ask`.
    pub(crate) fn set_model(&mut self, model: String) {
        self.overrides.model = Some(model);
    }

    /// CC `this.config.userSpecifiedModel`.
    pub(crate) fn user_specified_model(&self) -> Option<&str> {
        self.overrides.model.as_deref()
    }

    /// The engine's AppState, once its store is made.
    #[cfg(test)]
    pub(crate) fn app_state_for_test(
        &self,
    ) -> Option<Arc<crate::state::app_state_store::AppState>> {
        self.app_store.as_ref().map(|store| store.get())
    }

    /// Maps to: CC `main.tsx:3728-3731` with `print.ts:517-532`: the print
    /// launch makes the headless store before `runHeadless`, which subscribes
    /// it to settings changes at once. The latest change `held` since the
    /// detector started is applied to it as its listener would have, so every
    /// change from then on reaches the launch's permission context. `Err`
    /// leaves no store (and drops the held change); the first submit or
    /// control request that needs one tries again, and fails there.
    pub(crate) async fn ensure_app_store(
        &mut self,
        held: HeldSettingsChange,
    ) -> Result<crate::state::store::AppStore, String> {
        let store = ensure_engine_app_store(
            &mut self.app_store,
            &self.config,
            self.resume.as_ref(),
            self.overrides.mcp_state.as_ref(),
            self.overrides.model.as_deref(),
            self.overrides.launch_permission.as_ref(),
        )
        .await;
        // The store's own listener takes it from here; dropping `held`
        // unsubscribes it.
        let latest = held
            .latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let (Ok(store), Some(source)) = (&store, latest) {
            apply_headless_settings_change(source, store);
        }
        store
    }

    /// The engine's store, made as the first submit or a control request
    /// makes it, for tests that put state in it before the first ask.
    #[cfg(test)]
    pub(crate) async fn ensure_app_store_for_test(&mut self) -> crate::state::store::AppStore {
        ensure_engine_app_store(
            &mut self.app_store,
            &self.config,
            self.resume.as_ref(),
            self.overrides.mcp_state.as_ref(),
            self.overrides.model.as_deref(),
            self.overrides.launch_permission.as_ref(),
        )
        .await
        .expect("the headless store")
    }

    /// The thinking config the next submit would run with.
    #[cfg(test)]
    pub(crate) fn initial_thinking_config_for_test(
        &self,
        settings: &crate::utils::settings::SettingsJson,
    ) -> crate::utils::thinking::ThinkingConfig {
        initial_thinking_config(&self.overrides.thinking, settings, &self.config)
    }

    /// CC `print.ts:2945-2955`: `options.thinkingConfig = …`, `None` for the
    /// `null` request (`undefined`).
    pub(crate) fn set_thinking(
        &mut self,
        thinking: Option<crate::utils::thinking::ThinkingConfig>,
    ) {
        self.overrides.thinking = Some(thinking);
    }

    /// CC hands every ask print's `currentAgents` (`print.ts:1751`, `:2199`),
    /// which `initialize` extends with the SDK's agents (`:4378-4382`). The
    /// port keeps them in the store's agent definitions, read from the
    /// bootstrap when the store is made; the print launch makes it before
    /// `initialize`, so it reads them again here.
    pub(crate) fn refresh_agent_definitions(&mut self) {
        if let Some(store) = &self.app_store {
            let definitions =
                crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(
                    &crate::bootstrap::state::get_original_cwd(),
                );
            store.replace_with(|state| state.agent_definitions = Arc::new(definitions));
        }
    }

    /// Maps to: CC `print.ts:2897-2902`, the `setAppState` that turns
    /// `promptSuggestionEnabled` on for an SDK that asked for suggestions,
    /// leaving the state as it is when the flag is already on.
    pub(crate) async fn enable_prompt_suggestions(&mut self) -> Result<(), String> {
        let store = ensure_engine_app_store(
            &mut self.app_store,
            &self.config,
            self.resume.as_ref(),
            self.overrides.mcp_state.as_ref(),
            self.overrides.model.as_deref(),
            self.overrides.launch_permission.as_ref(),
        )
        .await?;
        store.set_state(|prev| {
            if prev.prompt_suggestion_enabled {
                return crate::state::store::UpdateDecision::Same(());
            }
            let mut next = (**prev).clone();
            next.prompt_suggestion_enabled = true;
            crate::state::store::UpdateDecision::Replace {
                next: Arc::new(next),
                result: (),
            }
        });
        Ok(())
    }

    /// Maps to: CC `print.ts:2918-2932` with `handleSetPermissionMode`
    /// (`:4568-4642`). The store's permission context takes the mode through
    /// `transitionPermissionMode`; a bypass the settings disable or the launch
    /// did not make available, or an auto mode its gate refuses, is the
    /// returned error and leaves the context as it was. `isUltraplanMode`
    /// takes the request's flag either way (`m.ultraplan ??
    /// prev.isUltraplanMode`). `respond` gets the outcome before the store is
    /// written — CC's handler enqueues the control response inside the
    /// `setAppState` updater — so the response precedes the status line the
    /// store's onChange reports a mode change with.
    ///
    /// `None` is a requested mode `PermissionMode` cannot hold, which CC
    /// would take as it is; the port refuses it (Rust-only).
    pub(crate) async fn set_permission_mode(
        &mut self,
        mode: Option<crate::types::permissions::PermissionMode>,
        ultraplan: Option<bool>,
        respond: impl FnOnce(&Result<(), String>),
    ) -> Result<(), String> {
        use crate::types::permissions::PermissionMode;
        use crate::utils::permissions::permission_setup;
        let store = match ensure_engine_app_store(
            &mut self.app_store,
            &self.config,
            self.resume.as_ref(),
            self.overrides.mcp_state.as_ref(),
            self.overrides.model.as_deref(),
            self.overrides.launch_permission.as_ref(),
        )
        .await
        {
            Ok(store) => store,
            Err(error) => {
                let outcome = Err(error);
                respond(&outcome);
                return outcome;
            }
        };
        // CC runs the handler inside the `setAppState` updater: the check
        // reads `prev`, the response is enqueued, then the new state
        // installs and its onChange runs.
        store.replace_with(|state| {
            let context = &*state.tool_permission_context;
            let next = match mode {
                None => Err("Invalid permission mode".to_string()),
                Some(PermissionMode::BypassPermissions)
                    if permission_setup::is_bypass_permissions_mode_disabled() =>
                {
                    Err("Cannot set permission mode to bypassPermissions because it is disabled by settings or configuration".to_string())
                }
                Some(PermissionMode::BypassPermissions)
                    if !context.is_bypass_permissions_mode_available =>
                {
                    Err("Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions".to_string())
                }
                Some(PermissionMode::Auto)
                    if crate::utils::feature_flags::feature_enabled(
                        crate::utils::feature_flags::FeatureFlag::TranscriptClassifier,
                    ) && !permission_setup::is_auto_mode_gate_enabled() =>
                {
                    Err(match permission_setup::get_auto_mode_unavailable_reason() {
                        Some(reason) => format!(
                            "Cannot set permission mode to auto: {}",
                            permission_setup::get_auto_mode_unavailable_notification(reason)
                        ),
                        None => "Cannot set permission mode to auto".to_string(),
                    })
                }
                Some(mode) => {
                    use crate::utils::permissions::permission_mode::permission_mode_internal_name;
                    let mut next = permission_setup::transition_permission_mode(
                        permission_mode_internal_name(context.mode),
                        permission_mode_internal_name(mode),
                        context,
                    );
                    next.mode = mode;
                    Ok(next)
                }
            };
            let outcome = next.as_ref().map(|_| ()).map_err(Clone::clone);
            respond(&outcome);
            if let Ok(next) = next {
                state.set_tool_permission_context(next);
            }
            if let Some(ultraplan) = ultraplan {
                state.is_ultraplan_mode = Some(ultraplan);
            }
            outcome
        })
    }

    /// The store print's control handlers read and write through
    /// `getAppState`/`setAppState`; `None` before anything has made it.
    pub(crate) fn app_store(&self) -> Option<&crate::state::store::AppStore> {
        self.app_store.as_ref()
    }

    /// Maps to: CC print's `get_context_usage` handler (`print.ts:2961-2975`),
    /// which builds its options at request time — `mainLoopModel:
    /// getMainLoopModel()`, `tools: buildAllTools(appState)`,
    /// `agentDefinitions: appState.agentDefinitions`, `customSystemPrompt`,
    /// `appendSystemPrompt` — and hands `collectContextData` those with
    /// `messages: mutableMessages` and `getAppState`. Here they ride a
    /// tool-use context, which print turns into the collector's request.
    pub(crate) async fn context_usage_context(
        &mut self,
    ) -> Result<crate::tool::ToolUseContext, String> {
        let store = ensure_engine_app_store(
            &mut self.app_store,
            &self.config,
            self.resume.as_ref(),
            self.overrides.mcp_state.as_ref(),
            self.overrides.model.as_deref(),
            self.overrides.launch_permission.as_ref(),
        )
        .await?;
        let app_state = store.get();
        let permission = (*app_state.tool_permission_context).clone();
        let (tool_schema, tool_schema_from_init) = self.tool_schema();
        let tools = build_all_tools_off_executor(
            tool_schema.cloned(),
            tool_schema_from_init,
            permission.clone(),
            app_state.mcp.tools.clone(),
        )
        .await?;
        let mut context = tokio::task::spawn_blocking(move || {
            crate::tool::ToolUseContext::with_permission_context(permission)
        })
        .await
        .map_err(|error| error.to_string())?;
        context.app_store = crate::tool::AppStoreRef::new(store);
        context.tools = tools;
        // `getMainLoopModel()` (`print.ts:2967`), which filters a model the
        // availableModels allowlist does not hold (`model.ts:72-75`).
        context.main_loop_model = Some(crate::utils::model::model::get_main_loop_model());
        context.agent_definitions = app_state.agent_definitions.clone();
        let (custom_system_prompt, append_system_prompt) =
            resolve_system_prompt_overrides(&self.config, &self.overrides);
        context.custom_system_prompt = custom_system_prompt;
        context.append_system_prompt = append_system_prompt;
        context.messages = self.mutable_messages.clone();
        Ok(context)
    }

    pub(crate) fn seed_read_state(
        &mut self,
        seed: crate::utils::query_helpers::ReadFileStateEntry,
    ) {
        self.overrides
            .read_state_seeds
            .retain(|entry| entry.path != seed.path);
        self.overrides.read_state_seeds.push(seed);
    }

    /// Maps to: CC `getAppState().mcp` as print's control handlers read it
    /// (`print.ts:1612-1614`, `:3134`, `:3203`). Before any store is made (the
    /// print launch makes it at once), the engine's own set is what the store
    /// will start from.
    pub(crate) fn mcp_state(&self) -> Arc<crate::state::app_state_store::McpState> {
        match self.app_store.as_ref() {
            Some(store) => Arc::clone(&store.get().mcp),
            None => Arc::new(self.overrides.mcp_state.clone().unwrap_or_default()),
        }
    }

    pub(crate) fn mcp_state_mut(&mut self) -> &mut crate::state::app_state_store::McpState {
        self.overrides
            .mcp_state
            .get_or_insert_with(Default::default)
    }

    /// Maps to: the `setAppState` print hands its control handlers. The MCP
    /// handlers update one server in place (`print.ts:3154-3175`,
    /// `:3236-3275`), so whatever another writer put into the store — an
    /// `McpAuthTool` authentication, another server's entry — stays.
    ///
    /// Before any store is made (the print launch makes it at once), the
    /// engine's own set, which the handlers also update
    /// ([`Self::mcp_state_mut`]), is what the store starts from.
    pub(crate) fn set_app_state(
        &self,
        f: impl FnOnce(&mut crate::state::app_state_store::AppState),
    ) {
        if let Some(store) = self.app_store.as_ref() {
            store.replace_with(f);
        }
    }
}

/// Maps to CC `QueryEngine.ts:1186-1295` exported `ask(...)`, retaining one engine across SDK turns.
///
/// Everything the ask yields, its result included, goes to the output sink;
/// `Err` is CC's ask throwing (print's `run()` catch, `print.ts:2424-2452`).
pub(crate) async fn ask(
    engine: &mut QueryEngine,
    prompt: crate::utils::process_user_input::PromptValue,
    replay_input: Option<QueryEngineReplayInput>,
    orphaned_permission: Option<crate::utils::message_queue_manager::OrphanedPermission>,
) -> Result<(), String> {
    // `:1216`, `:1275`: the ask hands it to the engine it builds.
    engine.orphaned_permission = orphaned_permission;
    engine.submit_message(prompt, replay_input).await
}

fn emit_output(sink: Option<&QueryEngineOutputSink>, value: serde_json::Value) {
    if let Some(sink) = sink {
        sink(value);
    }
}

/// CC `recordTranscript(messages)` as the QueryEngine calls it: no team
/// info, no parent hint. Where CC awaits it, a failure throws out of the ask
/// (`Err`); where CC does not ([`log_void_record`]), it is only logged.
fn record_transcript<'a>(messages: impl IntoIterator<Item = &'a Message>) -> Result<(), String> {
    crate::utils::session_storage::record_typed_messages_with_team(messages, None, None)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// A record CC fires with `void` (assistant, progress and attachment
/// messages, `--bare`'s pre-query write): its failure is an unhandled
/// rejection, which the process logs and carries on from.
fn log_void_record(recorded: Result<(), String>) {
    if let Err(error) = recorded {
        crate::utils::debug::log_for_debugging(&format!(
            "Failed to record the transcript: {error}"
        ));
    }
}

/// CC `if (persistSession) { if (isEnvTruthy(CLAUDE_CODE_EAGER_FLUSH) ||
/// isEnvTruthy(CLAUDE_CODE_IS_COWORK)) await flushSessionStorage() }`, the
/// block every QueryEngine flush point repeats (`QueryEngine.ts:456-461`,
/// `:610-615`, `:844-849`, `:974-979`, `:1017-1022`, `:1074-1079`). Awaited,
/// so a failure throws out of the ask.
async fn flush_if_eager() -> Result<(), String> {
    use crate::utils::env_utils::is_env_truthy;
    use crate::utils::process_env::var;
    if !crate::utils::session_storage::is_session_write_enabled()
        || !(is_env_truthy(var("CLAUDE_CODE_EAGER_FLUSH").as_deref())
            || is_env_truthy(var("CLAUDE_CODE_IS_COWORK").as_deref()))
    {
        return Ok(());
    }
    crate::utils::session_storage::flush_session_storage()
        .await
        .map_err(|error| error.to_string())
}

/// CC's local `messages` (`QueryEngine.ts:434`) read out of
/// `mutableMessages`: everything up to `turn_start`, where CC copied it,
/// then what the loop pushed to both arrays — all but the system messages
/// other than compact boundaries, which go to `mutableMessages` only
/// (`:897-916`).
///
/// Faithful to a CC defect: the next submit copies those system messages
/// into its `messages`, and its first record writes them under the last
/// recorded message before them, which the next user message then
/// follows. A turn whose request retried (an `api_error` system message)
/// leaves its reply on a dead branch that `--resume` drops (QE census §5
/// item 2, measured on 2.1.88).
fn transcript_view(messages: &[Message], turn_start: usize) -> impl Iterator<Item = &Message> {
    let (copied, pushed) = messages.split_at(turn_start.min(messages.len()));
    copied.iter().chain(pushed.iter().filter(|message| {
        !matches!(
            message,
            Message::System(system)
                if !matches!(system, crate::types::message::SystemMessage::CompactBoundary { .. })
        )
    }))
}

/// One message the query yielded, placed and recorded the way
/// `QueryEngine.ts:686-933` does. `Err` is an awaited record failing, which
/// throws out of CC's ask.
fn push_query_message(
    messages: &mut Vec<Message>,
    turn_start: &mut usize,
    message: Message,
) -> Result<(), String> {
    use crate::types::message::SystemMessage;
    match &message {
        // `:687-731`: assistant, user and compact boundary messages join
        // `messages` and are recorded — assistants without waiting (`void`),
        // the others awaited.
        Message::Assistant(_)
        | Message::User(_)
        | Message::System(SystemMessage::CompactBoundary { .. }) => {
            let awaited = !matches!(message, Message::Assistant(_));
            let mut splices = false;
            if let Message::System(SystemMessage::CompactBoundary {
                compact_metadata: Some(metadata),
                ..
            }) = &message
            {
                splices = true;
                // `:695-716`: before writing the boundary, record what is
                // still only in memory up through the preserved segment's
                // tail — from `mutableMessages`, system messages included —
                // so the tail→head relink on resume finds it.
                let tail_uuid = metadata
                    .preserved_segment
                    .as_ref()
                    .and_then(|segment| segment.get("tailUuid"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|uuid| !uuid.is_empty());
                if let Some(tail_index) = tail_uuid.and_then(|tail_uuid| {
                    messages
                        .iter()
                        .rposition(|message| message.uuid() == tail_uuid)
                }) {
                    record_transcript(&messages[..=tail_index])?;
                }
            }
            messages.push(message);
            let recorded = record_transcript(transcript_view(messages, *turn_start));
            if awaited {
                if let Err(error) = recorded {
                    // CC threw before its switch pushed the message onto
                    // `mutableMessages`.
                    messages.pop();
                    return Err(error);
                }
            } else {
                log_void_record(recorded);
            }
            if splices {
                // `:918-933`: a boundary with metadata releases everything
                // before it, in both arrays; what follows is all this turn's.
                let boundary_index = messages.len() - 1;
                messages.drain(..boundary_index);
                *turn_start = 0;
            }
        }
        // `:771-781`, `:829-835`: recorded inline, so the next record's
        // prefix walk sees them as recorded (CC's reason; progress itself is
        // dropped by `isLoggableMessage` and never reaches the file).
        Message::Progress(_) | Message::Attachment(_) => {
            messages.push(message);
            log_void_record(record_transcript(transcript_view(messages, *turn_start)));
        }
        Message::System(_) => messages.push(message),
    }
    Ok(())
}

/// One pending read-state seed applied as `mergeFileStateCaches`
/// (`fileStateCache.ts:129-142`) and `setReadFileCache` (`print.ts:2174-2179`)
/// apply it: over a missing entry or an older one. JS `>` with an undefined
/// timestamp on either side is false.
fn apply_read_state_seed(
    read_file_state: &crate::tool::SharedFileStateCache,
    seed: crate::utils::query_helpers::ReadFileStateEntry,
) {
    let newer = match read_file_state.get(std::path::Path::new(&seed.path)) {
        None => true,
        Some(existing) => matches!(
            (seed.timestamp_ms, existing.timestamp_ms),
            (Some(seed), Some(existing)) if seed > existing
        ),
    };
    if newer {
        read_file_state.set_entry(seed);
    }
}

/// The engine's AppState store, made from the headless initial state the
/// first time something needs it: the print launch right after it makes the
/// engine ([`QueryEngine::ensure_app_store`]), else a submit or a control
/// request that writes it (`set_permission_mode`). CC makes it before the
/// first ask (`main.tsx:3728-3731` `createStore(headlessInitialState,
/// onChangeAppState)`), and every later read and write goes through it; the
/// store shares the canonical onChange choke point (mode externalization,
/// model/verbose/expandedView persistence, settings-driven auth-cache reset).
/// `effective_model` is the launch `effectiveModel` CC's headless initial
/// state reads (`main.tsx:3714`): the engine's `userSpecifiedModel`, which no
/// `set_model` has moved yet when the launch makes the store.
/// `launch_permission` is the launch's tool permission context; without one
/// (an engine no launch made) it is resolved here.
async fn ensure_engine_app_store(
    app_store: &mut Option<crate::state::store::AppStore>,
    config: &CliConfig,
    resume: Option<&crate::utils::session_restore::ProcessedResume>,
    mcp_state: Option<&crate::state::app_state_store::McpState>,
    effective_model: Option<&str>,
    launch_permission: Option<&crate::main::ResolvedPermissionLaunch>,
) -> Result<crate::state::store::AppStore, String> {
    if let Some(store) = app_store.as_ref() {
        return Ok(store.clone());
    }
    let settings = crate::utils::settings::get_settings_with_errors();
    let workspace_trusted = crate::utils::config::check_has_trust_dialog_accepted();
    let startup_settings = settings.settings.clone();
    let startup_errors = settings.errors.clone();
    let startup_config = config.clone();
    let effective_model = effective_model.map(str::to_owned);
    let launch_permission = launch_permission.cloned();
    let mut initial_state = tokio::task::spawn_blocking(move || {
        crate::main::build_headless_initial_app_state(
            &startup_settings,
            &startup_errors,
            workspace_trusted,
            &startup_config,
            effective_model.as_deref(),
            launch_permission,
        )
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    if let Some(processed) = resume {
        processed.apply_to_app_state(&mut initial_state);
    }
    // The LSP manager is the launch's (`cli/print.rs#run`, CC `main.tsx:3356`).
    initial_state.mcp = Arc::new(mcp_state.cloned().unwrap_or_default());
    let store = crate::state::store::AppStore::new(
        initial_state,
        Some(crate::state::on_change_app_state::default_on_change()),
    );
    *app_store = Some(store.clone());
    start_headless_store_watchers(&store);
    Ok(store)
}

/// What CC starts once the headless store exists: the bypass and auto mode
/// gate checks (`main.tsx:3733-3755`), detached, and the settings change
/// subscription a headless session has instead of `useSettingsChange`
/// (`print.ts:517-532`), never unsubscribed.
fn start_headless_store_watchers(store: &crate::state::store::AppStore) {
    let context = store.get().tool_permission_context.clone();
    // CC `void`s both checks: detached work (PORTING.md A3).
    let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work();
    // `:3735-3740`. `--allow-dangerously-skip-permissions`, CC's other leg,
    // is not a flag the port parses.
    if let Some(runtime) = runtime.as_ref()
        && context.mode == crate::types::permissions::PermissionMode::BypassPermissions
    {
        let context = context.clone();
        runtime.spawn(async move {
            crate::utils::permissions::permission_setup::check_and_disable_bypass_permissions(
                &context,
            )
            .await;
        });
    }
    // `:3742-3755`: gated on TRANSCRIPT_CLASSIFIER, so the kill switch runs
    // for external builds too.
    if let Some(runtime) = runtime.as_ref()
        && crate::utils::permissions::permission_setup::is_transcript_classifier_feature_enabled()
    {
        let store = store.clone();
        // Read when the check starts, as CC's `headlessStore.getState()`.
        let fast_mode = store.get().fast_mode;
        runtime.spawn(async move {
            let result = crate::utils::permissions::permission_setup::verify_auto_mode_gate_access(
                &context,
                Some(fast_mode),
            )
            .await;
            store.set_state(|prev| {
                let next_context = (result.update_context)(&prev.tool_permission_context);
                if Arc::ptr_eq(&next_context, &prev.tool_permission_context) {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = prev.as_ref().clone();
                next.tool_permission_context = next_context;
                crate::state::store::UpdateDecision::Replace {
                    next: Arc::new(next),
                    result: (),
                }
            });
        });
    }
    let subscriber_store = store.clone();
    // The handle is dropped, not used: dropping it does not unsubscribe.
    let _ = crate::utils::settings::change_detector::subscribe(Arc::new(move |source| {
        apply_headless_settings_change(source, &subscriber_store);
    }));
}

/// Maps to: CC `print.ts:520-531`, the headless store's settings listener:
/// the change applied, and in headless mode the denormalized `fastMode`
/// field synced from settings (the TUI manages it through the UI).
fn apply_headless_settings_change(
    source: crate::utils::settings::constants::SettingSource,
    store: &crate::state::store::AppStore,
) {
    crate::utils::settings::apply_settings_change::apply_settings_change(source, store);
    if crate::utils::fast_mode::is_fast_mode_enabled() {
        store.replace_with(|state| {
            state.fast_mode = state.settings.fast_mode == Some(true)
                && state.settings.fast_mode_per_session_opt_in != Some(true);
        });
    }
}

/// Settings changes held from the settings change detector's start until the
/// headless store subscribes (Rust-only). CC subscribes the store at
/// `runHeadless`'s start (`print.ts:517-532`), before the resume load and
/// the input checks; the port makes the store with the engine, after them,
/// so the latest change in between is kept and handed to the store when it
/// is made ([`QueryEngine::ensure_app_store`]). Applying a change recomputes
/// from disk, so seeing one twice is harmless.
pub(crate) struct HeldSettingsChange {
    latest: Arc<std::sync::Mutex<Option<crate::utils::settings::constants::SettingSource>>>,
    subscription: crate::utils::settings::change_detector::SettingsChangeUnsubscribe,
}

impl HeldSettingsChange {
    /// Starts holding: subscribes to the settings change detector.
    pub(crate) fn hold() -> Self {
        let latest = Arc::new(std::sync::Mutex::new(None));
        let sink = Arc::clone(&latest);
        let subscription =
            crate::utils::settings::change_detector::subscribe(Arc::new(move |source| {
                *sink
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(source);
            }));
        Self {
            latest,
            subscription,
        }
    }
}

impl Drop for HeldSettingsChange {
    fn drop(&mut self) {
        self.subscription.unsubscribe();
    }
}

struct QueryRunInput<'a> {
    config: &'a CliConfig,
    prompt: crate::utils::process_user_input::PromptValue,
    /// Schema for StructuredOutput tool creation (a truthy argv schema wins,
    /// print.ts:1493).
    tool_schema: Option<serde_json::Value>,
    /// Whether `tool_schema` came from the SDK `initialize` control request
    /// rather than argv `--json-schema`. Decides WHERE the tool joins the pool:
    /// argv → `main.tsx:2785` (`tools` before `buildAllTools` sorts), init →
    /// `print.ts:1492-1498` (appended after the sorted pool).
    tool_schema_from_init: bool,
    /// Schema whose truthiness is `structured_required` (init wins,
    /// print.ts:2166).
    engine_schema: Option<serde_json::Value>,
    app_store: &'a mut Option<crate::state::store::AppStore>,
    /// CC `this.mutableMessages`.
    messages: &'a mut Vec<Message>,
    read_file_state: &'a crate::tool::SharedFileStateCache,
    resume: &'a mut Option<crate::utils::session_restore::ProcessedResume>,
    replay_input: Option<QueryEngineReplayInput>,
    run_session_start_hooks: bool,
    #[cfg(test)]
    ask_context: &'a mut Option<crate::tool::ToolUseContext>,
    overrides: &'a QueryEngineOverrides,
    active_abort: Option<&'a SharedActiveQueryState>,
    output_sink: Option<&'a QueryEngineOutputSink>,
    can_use_tool: crate::tool::CanUseToolCallback,
    handle_elicitation: crate::tool::HandleElicitationCallback,
    orphaned_permission: Option<crate::utils::message_queue_manager::OrphanedPermission>,
}

/// A SessionStart `initialUserMessage` in front of the ask's prompt. CC
/// queues it ahead of the input (`print.ts:697-705` `prependUserMessage`),
/// and the queue joins it with the prompt after it (`joinPromptValues`,
/// `:428-434`): strings newline-joined, and with a block input the message
/// becomes a text block before the blocks.
fn prepend_initial_user_message(initial_user_message: String, prompt: PromptValue) -> PromptValue {
    match prompt {
        PromptValue::Text(text) => PromptValue::Text(format!("{initial_user_message}\n{text}")),
        PromptValue::Blocks(mut blocks) => {
            blocks.insert(
                0,
                serde_json::json!({"type": "text", "text": initial_user_message}),
            );
            PromptValue::Blocks(blocks)
        }
    }
}

/// Internal Rust lowering of CC `QueryEngine.ts:209-1156` `submitMessage()`
/// onto the shared `query.ts` actor.
async fn run_query(input: QueryRunInput<'_>) -> Result<(), String> {
    let QueryRunInput {
        config,
        mut prompt,
        tool_schema,
        tool_schema_from_init,
        engine_schema,
        app_store,
        messages,
        read_file_state,
        resume: resume_slot,
        replay_input,
        run_session_start_hooks,
        #[cfg(test)]
        ask_context,
        overrides,
        active_abort,
        output_sink,
        can_use_tool,
        handle_elicitation,
        orphaned_permission,
    } = input;
    #[cfg(test)]
    {
        *ask_context = None;
    }
    // CC `print.ts:2155` passes `cwd: cwd()` (the process cwd) into each
    // `ask()`, and `QueryEngine.ts:239` `setCwd(cwd)` starts every submit from
    // it: a Bash `cd` lasts for one ask's tool loop, not across asks. A name
    // in `--tools` that matches no tool is not an error: the permission setup
    // disallows every tool outside the list (`permissionSetup.ts:902-910`).
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    crate::utils::shell::set_cwd(&cwd, None)?;
    // CC `QueryEngine.ts:241`; every result's `duration_ms` counts from here.
    let started = std::time::Instant::now();
    // CC's engine fields (`QueryEngine.ts:188-189`), fresh for every ask since
    // print builds a new engine per ask (`:1249`).
    let permission_denials = PermissionDenials::default();
    let mut total_usage = crate::services::api::logging::EMPTY_USAGE;
    let deps = crate::query::deps::ProductionDeps;
    let settings = crate::utils::settings::get_settings_with_errors();
    if settings.settings.cleanup_period_days == Some(0) {
        crate::bootstrap::state::set_session_persistence_disabled(true);
    }
    // CC main.tsx:2596-2634 initializes permissions once; QueryEngine.ts:273
    // reads the existing getAppState store on later turns.
    // Re-running startup here would re-stat directories and repeat warnings.
    let store_existed = app_store.is_some();
    let app_store = ensure_engine_app_store(
        app_store,
        config,
        resume_slot.as_ref(),
        overrides.mcp_state.as_ref(),
        overrides.model.as_deref(),
        overrides.launch_permission.as_ref(),
    )
    .await?;
    // CC `print.ts:1988`: the ask's one `appState` read. Its `mcp` is the
    // launch's set (`ensure_engine_app_store`) with whatever the control
    // handlers ([`QueryEngine::set_app_state`]) and the ask's tools
    // (`McpAuthTool`) wrote since.
    let mut initial_state = app_store.get().as_ref().clone();
    // CC `print.ts:2148-2151`: `uniqBy([...currentCommands,
    // ...appState.mcp.commands], 'name')` — the launch's table and the MCP
    // commands of that same read, the first of a name winning.
    let mut command_names = std::collections::HashSet::new();
    let commands = Arc::new(
        overrides
            .commands
            .iter()
            .chain(initial_state.mcp.commands.iter())
            .filter(|command| command_names.insert(command.name.clone()))
            .cloned()
            .collect::<Vec<_>>(),
    );
    let submitter = crate::utils::handle_prompt_submit::HandlePromptSubmit::new(commands.clone());
    // A store this ask made holds the resume already. One made before it —
    // by an earlier ask, or by a control request (which applied it too) —
    // gets it in this ask's copy; `apply_to_app_state` is idempotent.
    if store_existed {
        if let Some(processed) = resume_slot.as_ref() {
            processed.apply_to_app_state(&mut initial_state);
        }
    }
    let permission = (*initial_state.tool_permission_context).clone();
    // This existing constructor also builds the eager tool registry; keep
    // that read off the single-thread process executor as well.
    let context_permission = permission.clone();
    // The ask's async context (its workload) goes with it (PORTING A5).
    let context_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let mut context = tokio::task::spawn_blocking(move || {
        context_async_context
            .sync_scope(|| crate::tool::ToolUseContext::with_permission_context(context_permission))
    })
    .await
    .map_err(|error| error.to_string())?;
    context.app_store = crate::tool::AppStoreRef::new(app_store);
    // Maps to CC `QueryEngine.ts:360-361` `customSystemPrompt, appendSystemPrompt`
    // on the tool-use context options. `query.ts:685-686` reads the latter back
    // as `hasAppendSystemPrompt`, which is what flips `getCLISyspromptPrefix`
    // from "You are a Claude agent, built on Anthropic's Claude Agent SDK." to
    // the "...running within the Claude Agent SDK." preset for `-p
    // --append-system-prompt` runs — the block the server's cache policy
    // prefix-matches on. Assigned below with the other per-ask options.
    let (custom_system_prompt, append_system_prompt) =
        resolve_system_prompt_overrides(config, overrides);
    let initial_main_loop_model = initial_main_loop_model(overrides);
    // QueryEngine.ts:331, :671, :1005 test `jsonSchema` for truthiness.
    let structured_required = engine_schema
        .as_ref()
        .is_some_and(crate::utils::zod::js_to_boolean);
    context.tools = build_all_tools_off_executor(
        tool_schema,
        tool_schema_from_init,
        permission.clone(),
        initial_state.mcp.tools.clone(),
    )
    .await?;
    // A resumed conversation, as `loadInitialMessages` loaded it; the first
    // ask consumes it (its app state is applied above, its reads seeded the
    // engine's cache).
    let resumed = resume_slot.take().is_some();
    // CC `QueryEngine.ts:369`, `:517`: the engine's own cache. The trigger
    // Sets and the loaded nested memory paths are this ask's, fresh
    // (`:370-372`, `:518-520`), as a new engine per ask has them (`:198`).
    context.read_file_state = read_file_state.clone();
    // CC print builds `processUserInputContext` afresh on every ask
    // (QueryEngine.ts:335-395, print.ts:2155-2185) from the current app state
    // and options; only the engine-held cache carries over.
    context.commands = commands;
    // CC `QueryEngine.ts:356-357`, `:504-505`: `mcpClients` (print's
    // `allMcpClients`, `print.ts:1989-1993`, `:2158`) and `mcpResources: {}`.
    // `allMcpClients` is `appState.mcp.clients` plus the SDK servers'
    // (`sdkClients`) and the dynamic ones (`dynamicMcpState.clients`); this
    // port has neither of those two sources, so the app state's are all.
    context.mcp_clients = initial_state.mcp.clients.clone();
    context.mcp_resources = indexmap::IndexMap::new();
    context.agent_definitions = initial_state.agent_definitions.clone();
    context.is_non_interactive_session = true;
    // `QueryEngine.ts:353` `verbose`: print's (`print.ts:2157`), the launch's
    // `options.verbose ?? getGlobalConfig().verbose` (`main.tsx:1848`).
    context.verbose = config.verbose
        || crate::utils::config::load_global_config()
            .verbose
            .unwrap_or(false);
    context.custom_system_prompt = custom_system_prompt;
    context.append_system_prompt = append_system_prompt;
    // CC `QueryEngine.ts:376-384`, `:524`: the engine's
    // `updateFileHistoryState`, over its `setAppState`.
    context.update_file_history_state = crate::tool::UpdateFileHistoryState::from_set_app_state(
        context.app_store.store_for_set_app_state(),
    );
    // CC QueryEngine.ts:348/496 — the config's handleElicitation leg rides the
    // tool-use context so MCP URL-elicitation retries reach the SDK consumer.
    context.handle_elicitation = handle_elicitation;
    // `QueryEngine.ts:394`, `:526`: print's `setSDKStatus`
    // (`print.ts:2201-2209`) writes a `system/status` message straight to the
    // output, between whatever the ask yields around it.
    context.set_sdk_status = match output_sink {
        Some(sink) => {
            let sink = sink.clone();
            crate::tool::SetSdkStatus::new(move |status| {
                sink(serde_json::json!({
                    "type": "system",
                    "subtype": "status",
                    "status": status,
                    "session_id": crate::bootstrap::state::get_session_id(),
                    "uuid": uuid::Uuid::new_v4().to_string(),
                }));
            })
        }
        None => crate::tool::SetSdkStatus::default(),
    };
    // `QueryEngine.ts:680`: this ask's query runs on print's `canUseTool`
    // (`print.ts:4267-4334`) wrapped to record denials, and so does every
    // subagent it starts (`runAgent.ts:753`), whose ask goes the same way
    // under its own `agent_id` and abort signal (`structuredIO.ts:601`).
    context.can_use_tool = wrapped_can_use_tool(can_use_tool, permission_denials.clone());
    // `--max-budget-usd` is `Number(value)` (`main.tsx:1450-1460`).
    context.max_budget_usd = config
        .max_budget_usd
        .as_deref()
        .map(js_string_to_number)
        .filter(|amount| !amount.is_nan());
    // CC `QueryEngine.ts:682`: the ask's query takes the engine's
    // `fallbackModel` as a parameter; a subagent's query does not.
    let fallback_model = config.fallback_model.as_deref().map(|fallback| {
        if fallback == "default" {
            crate::utils::model::model::get_default_main_loop_model()
        } else {
            crate::utils::model::model::parse_user_specified_model(fallback)
        }
    });
    context.main_loop_model = Some(initial_main_loop_model.clone());
    context.thinking_config = Some(initial_thinking_config(
        &overrides.thinking,
        &settings.settings,
        config,
    ));
    // CC `getReadFileCache` (`print.ts:2168-2171`): the pending seeds merge
    // into the cache this ask starts from; `QueryEngine::submit_message`
    // applies them again and clears them when the ask ends.
    for seed in &overrides.read_state_seeds {
        apply_read_state_seed(&context.read_file_state, seed.clone());
    }
    if run_session_start_hooks {
        // CC runs SessionStart in `loadInitialMessages`, never in the
        // QueryEngine. A resumed conversation's 'resume' hooks ran in
        // `loadConversationForResume` and their messages are in the seed;
        // otherwise 'startup' runs with no agent type and no model
        // (`print.ts:5193-5196`, `main.tsx:3674-3677`), here at the first
        // submit, into the array `loadInitialMessages` would have filled.
        if !resumed {
            // CC's run (`print.ts:686`) is before `initialize` registers any
            // SDK callback (`:4448`), so no SDK callback is called and its
            // batch cannot throw. This one follows `initialize`, so it calls
            // them and can throw, a reach of the port's alone. Seam: logged,
            // with no message, and the session goes on; the settled hooks'
            // messages, context and watch paths that CC would keep are lost.
            let hook_messages = crate::utils::session_start::process_session_start_hooks(
                "startup", None, None, None, false,
            )
            .await
            .unwrap_or_else(|thrown| {
                crate::utils::log::log_error(crate::utils::log::LogError::new(thrown));
                Vec::new()
            });
            messages.extend(hook_messages.into_iter().map(Message::Attachment));
        }
    }
    // `takeInitialUserMessage()` once after `loadInitialMessages`
    // (`print.ts:697-705`), whichever hooks set it — it is taken once, so
    // only the first ask finds it. CC queues it as a prompt of its own, which
    // an orphaned permission's `[]` (an ask of its own, `:1946-1961`) never
    // joins; the port keeps it for the next ask rather than merge it there.
    if orphaned_permission.is_none()
        && let Some(initial_user_message) = crate::utils::session_start::take_initial_user_message()
    {
        prompt = prepend_initial_user_message(initial_user_message, prompt);
    }
    // Maps to CC `QueryEngine.ts:288-300` `await fetchSystemPromptParts({
    // tools, mainLoopModel: initialMainLoopModel, additionalWorkingDirectories:
    // Array.from(initialAppState.toolPermissionContext
    // .additionalWorkingDirectories.keys()), mcpClients, customSystemPrompt })`,
    // before `processUserInput` (`:416`): the ask's tools and the app state it
    // started from, so a failure here leaves the input unprocessed. This
    // subtree also reads the skill catalog, including after settings/cache
    // invalidation.
    let additional_working_directories: Vec<String> = permission
        .additional_working_directories
        .keys()
        .cloned()
        .collect();
    // CC `QueryEngine.ts:327-333`: the Stop-hook enforcement (the stand-in
    // after the query) is registered only when the pool holds the tool.
    let structured_output_enforced = structured_required
        && context.tools.iter().any(|tool| {
            crate::types::tools::tool_matches_name(
                tool,
                crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME,
            )
        });
    let prompt_config = config.clone();
    let prompt_tools = context.tools.clone();
    let prompt_clients = context.mcp_clients.clone();
    let prompt_overrides = overrides.clone();
    let prompt_model = initial_main_loop_model.clone();
    let prompt_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let prompt_parts = tokio::task::spawn_blocking(move || {
        prompt_async_context.sync_scope(|| {
            resolve_system_prompt(
                &prompt_config,
                &prompt_model,
                &prompt_tools,
                &additional_working_directories,
                &prompt_clients,
                &prompt_overrides,
            )
        })
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|parts| parts);
    let (system_prompt, mut user_context, system_context) = match prompt_parts {
        Ok(parts) => parts,
        Err(error) => return Err(error),
    };
    // Maps to: CC `QueryEngine.ts:301-307`: coordinator context is an
    // entrypoint-owned addition to fetchSystemPromptParts' base user context.
    let mcp_names: Vec<&str> = context
        .mcp_clients
        .iter()
        .map(|server| server.name())
        .collect();
    let scratchpad_dir = crate::utils::permissions::filesystem::is_scratchpad_enabled()
        .then(crate::utils::permissions::filesystem::get_scratchpad_dir);
    user_context.extend(
        crate::coordinator::coordinator_mode::get_coordinator_user_context(
            &mcp_names,
            scratchpad_dir.as_deref(),
        ),
    );
    let command_permission_store = context.app_store.clone();
    // The context a submit that ends without a query reports its init from.
    let context_before_input = context.clone();
    #[cfg(test)]
    {
        *ask_context = Some(context.clone());
    }
    // The whole ask runs under its controller (`:368`, `:388`), which
    // `interrupt()` aborts (`:1158-1160`): the orphaned permission below, the
    // UserPromptSubmit hooks `processUserInput` runs, and the query, which
    // later takes the same controller. An interrupt that came before is
    // applied now.
    if let Some(active_abort) = active_abort {
        let controller = context.abort_controller.clone();
        let pending = {
            let mut state = active_abort
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.abort_controller = Some(controller.clone());
            state.pending_abort.take()
        };
        apply_pending_abort(&controller, pending);
    }
    // CC `QueryEngine.ts:397-408`: an orphaned permission runs its tool use
    // after the system prompt and before the input is processed, with the
    // context the input is processed with; what it adds joins the history
    // the input then sees, and what it yields goes out first.
    if let Some(orphaned_permission) = orphaned_permission {
        crate::utils::query_helpers::handle_orphaned_permission(
            orphaned_permission,
            &context,
            messages,
            |value| emit_output(output_sink, value),
        )
        .await?;
    }
    // CC `processUserInput({ context: { ...processUserInputContext,
    // messages: this.mutableMessages } })` (`QueryEngine.ts:416-428`).
    context.messages = messages.clone();
    // CC `processUserInputBase` resizes a block input's images before
    // anything reads it, a slash command's included
    // (`processUserInput.ts:316-336`); a failed resize throws out of the ask.
    // It runs inside the ask, so in its async context (PORTING A5).
    let (prompt, image_metadata_texts) = match prompt {
        PromptValue::Blocks(blocks) => {
            let resize_async_context =
                crate::utils::process_runtime::AsyncContextSnapshot::capture();
            let (blocks, texts) = tokio::task::spawn_blocking(move || {
                resize_async_context
                    .sync_scope(|| crate::utils::process_user_input::normalize_input_blocks(blocks))
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
            (PromptValue::Blocks(blocks), texts)
        }
        text => (text, Vec::new()),
    };
    // The replay acknowledges the submitted message's content as CC creates
    // it: the prompt value `processTextPrompt` is handed (`:89-94`), a
    // string or blocks, which the port's content cannot give back in its
    // shape (a string and one text block read alike). A slash input's rows
    // are the command's own — a string, or `prepareUserContent`'s blocks
    // with the preceding ones (`processSlashCommand.tsx:401-490`) — and are
    // read back: the port's content keeps a block array an array.
    let submitted_content = (output_sink.is_some()
        && config.replay_user_messages
        && !prompt
            .input_string()
            .is_some_and(|input| input.starts_with('/')))
    .then(|| prompt.to_json());
    // `inputString`, which the input's attachments are read from.
    let input_string = prompt.input_string().map(str::to_owned);
    let preceding_blocks = prompt.preceding_input_blocks().len();
    // An MCP prompt command: CC awaits its `getPromptForCommand` inside
    // `processUserInput` (`processSlashCommand.tsx:1170`); the port fetches
    // it first, as the REPL does, and the result takes the same hook tail
    // (`processUserInput.ts:174-262`). A block input's command is its last
    // text block (`inputString`, `:338-344`).
    let mcp_prompt = prompt
        .input_string()
        .filter(|input| input.starts_with('/'))
        .and_then(crate::utils::slash_command_parsing::parse_slash_command)
        .and_then(|parsed| {
            crate::services::mcp::client::find_mcp_prompt_command(&parsed.name, &context.commands)
                .filter(|command| crate::commands::is_command_enabled(command))
                .map(|command| (command.clone(), parsed.args))
        });
    // CC `QueryEngine.ts:425`: the SDK message's own id is the submitted
    // message's (`uuid || randomUUID()`, so an empty one is none).
    let submitted_uuid = replay_input
        .as_ref()
        .and_then(|input| input.uuid.clone())
        .filter(|uuid| !uuid.is_empty());
    let submitted = if let Some((mcp_command, args)) = mcp_prompt {
        // CC `processUserInput.ts:151` reads `appState` ahead of the awaited
        // dispatch (`:153`) and hands that read's mode to the hooks (`:184`).
        let permission_mode = context.get_app_state().tool_permission_context.mode;
        // A block input's blocks before its command text go with it, and its
        // images' metadata message follows the command's
        // (`processUserInput.ts:533-550`), ahead of the hooks.
        let mut processed =
            crate::utils::process_user_input::process_slash_command::process_mcp_prompt_slash_command(
                Some(
                    submitted_uuid
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                ),
                &mcp_command,
                &args,
                crate::utils::conversation::user_content_from_input_blocks(
                    prompt.preceding_input_blocks().iter().cloned(),
                ),
            )
            .await;
        crate::utils::process_user_input::add_image_metadata_message(
            &mut processed,
            image_metadata_texts,
        );
        // A `UserPromptSubmit` batch that threw rejects `processUserInput`,
        // which `submitMessage` does not catch (`QueryEngine.ts:416`): the
        // ask throws, and print's catch answers it (`print.ts:2424-2452`).
        submitter
            .complete_local_command_deferred_query(
                prompt,
                processed,
                context,
                permission_mode,
                &crate::bootstrap::state::get_session_id(),
            )
            .await?
    } else {
        // Headless input carries no pasted images; a block input's images
        // are its own blocks.
        // Maps to QueryEngine.ts:416 await processUserInput, whose rejection
        // throws out of the ask as above. The existing Rust
        // async submitter still includes synchronous local command callbacks;
        // run that whole subtree off the print executor, not just a warmed
        // catalog. It runs inside the ask, so in its async context: a
        // UserPromptSubmit hook's request is tagged with the ask's workload
        // in CC (PORTING A5).
        let input_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        // CC `QueryEngine.ts:426` `isMeta: options?.isMeta`.
        let is_meta = replay_input.as_ref().is_some_and(|input| input.is_meta);
        match tokio::task::spawn_blocking(move || {
            input_async_context.sync_scope(|| {
                crate::utils::process_runtime::block_on_from_sync(async move {
                    submitter
                        .submit_prompt_deferred_query_with_context(
                            prompt,
                            image_metadata_texts,
                            context,
                            Vec::new(),
                            Vec::new(),
                            submitted_uuid,
                            is_meta,
                        )
                        .await
                })
            })
        })
        .await
        {
            Ok(Some(submitted)) => submitted?,
            failed => {
                return Err(match failed {
                    Err(error) => error.to_string(),
                    _ => "Unable to initialize input processing runtime".to_string(),
                });
            }
        }
    };
    let mut submitted = submitted;
    // CC runs a `local` command's `call` inside `processUserInput`
    // (`processSlashCommand.tsx:869-947`), so what it answers with is the
    // input's messages. The port's dispatch hands the awaited calls back as
    // actions; of those, the headless table holds `/compact` and `/advisor`.
    let local_command_messages = match submitted.local_action.take() {
        Some(SlashCommandAction::CompactConversation {
            custom_instructions,
            context: compact_context,
            user_message,
            synthetic_caveat_message,
            ..
        }) => {
            let compact_context = Arc::unwrap_or_clone(compact_context);
            // `interrupt()` aborts the controller the compaction runs under
            // (`QueryEngine.ts:1158-1160`), one that came before it included.
            if let Some(active_abort) = active_abort {
                let controller = compact_context.abort_controller.clone();
                let pending = {
                    let mut state = active_abort
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.abort_controller = Some(controller.clone());
                    state.pending_abort.take()
                };
                apply_pending_abort(&controller, pending);
            }
            match run_compact_command(compact_context, custom_instructions).await {
                Ok(command_result) => {
                    // `compactConversation` cleared and refilled the engine's
                    // read cache in place (`compact.ts:518-522`).
                    Some(process_slash_command::compact_command_messages(
                        command_result,
                        synthetic_caveat_message,
                        user_message,
                    ))
                }
                // The local catch logs it and answers with `String(e)`
                // (`:935-946`).
                Err(error) => {
                    crate::utils::log::log_error(crate::utils::log::LogError::new(&error));
                    Some(messages_from_user_input(
                        &process_slash_command::local_text_command_result(
                            user_message,
                            Err(format!("Error: {error}")),
                        )
                        .messages,
                    ))
                }
            }
        }
        Some(SlashCommandAction::Advisor {
            args,
            context: advisor_context,
            user_message,
            ..
        }) => {
            let processed = process_slash_command::local_text_command_result(
                user_message,
                crate::commands::advisor::advisor::call(&args, &advisor_context).await,
            );
            // `:924-934`: a text result is the ask's `resultText`.
            submitted.result_text = processed.result_text;
            Some(messages_from_user_input(&processed.messages))
        }
        _ => None,
    };
    // CC `this.mutableMessages.push(...messagesFromUserInput)` and `const
    // messages = [...this.mutableMessages]` (`QueryEngine.ts:431-435`), right
    // after `processUserInput`: every message the input produced — users,
    // attachments, system rows — joins the history, querying or not. A
    // compaction's are appended too: only the query loop splices
    // (`:918-933`), and the request reads past the boundary.
    // A deferred command's messages come first: what the dispatch returned
    // with the action — a block input's images' metadata message — follows
    // them, as `addImageMetadataMessage` appends to the command's result
    // (`processUserInput.ts:550`).
    let mut messages_from_user_input = match local_command_messages {
        Some(mut command_messages) => {
            command_messages.extend(messages_from_user_input(&submitted.messages));
            command_messages
        }
        None => messages_from_user_input(&submitted.messages),
    };
    if let Some(base) = submitted.query_params.as_mut() {
        let context = &mut base.tool_use_context;
        if let Some(input) = input_string {
            insert_input_attachments(
                &input,
                preceding_blocks,
                context,
                messages,
                &mut messages_from_user_input,
            )
            .await?;
        }
        // CC rebuilds the context after `processUserInput`, with new trigger
        // sets (`QueryEngine.ts:492-527`): what the attachments' own reads
        // left in them is not for the query.
        context.nested_memory_attachment_triggers = Some(Default::default());
        context.dynamic_skill_dir_triggers = Some(Default::default());
    }
    messages.extend(messages_from_user_input.iter().cloned());
    // CC's local `messages` is a copy taken here; the system messages the
    // query loop appends to `mutableMessages` only (`:897-916`) never reach
    // it. [`transcript_view`] reads it out of `messages` from this mark.
    let mut turn_start = messages.len();
    // CC `QueryEngine.ts:436-463`: the input's messages go to the transcript
    // before anything else, so a process killed before any API response
    // still leaves a resumable transcript. The write is awaited, so a
    // failure ends the ask; `--bare` neither waits for it (`void
    // transcriptPromise`, so a failure goes unobserved) nor flushes.
    if !messages_from_user_input.is_empty() {
        let recorded = if crate::utils::env_utils::is_bare_mode() {
            log_void_record(record_transcript(messages.iter()));
            Ok(())
        } else {
            match record_transcript(messages.iter()) {
                Ok(()) => flush_if_eager().await,
                Err(error) => Err(error),
            }
        };
        recorded?;
    }
    // Maps to CC `QueryEngine.ts:476-486`: every processed headless turn
    // replaces the command-scoped allow bucket, including the empty reset on a
    // normal prompt or non-querying local command — a bare `setAppState` on
    // `prev`.
    let command_rules = submitted
        .allowed_tools
        .iter()
        .map(|rule| {
            crate::utils::permissions::permission_rule_parser::permission_rule_value_from_string(
                rule,
            )
        })
        .collect::<Vec<_>>();
    command_permission_store.set_app_state(|state| {
        let mut command_permission_context = (*state.tool_permission_context).clone();
        command_permission_context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Command,
            command_rules,
        );
        state.set_tool_permission_context(command_permission_context);
    });
    // CC `QueryEngine.ts:488`: a prompt command's own model runs this ask
    // (the system prompt was built with the initial one).
    let main_loop_model = submitted
        .model
        .clone()
        .unwrap_or_else(|| initial_main_loop_model.clone());
    // `getFastModeState(mainLoopModel, initialAppState.fastMode)`: the ask's
    // model and starting setting, read where each result is yielded.
    let fast_mode = (main_loop_model.as_str(), initial_state.fast_mode);
    // CC `QueryEngine.ts:540-551`: the init message, every ask, whether or not
    // it queries, once the user's message(s) went to the transcript
    // (`:436-463`). Its model is the one the ask runs with. (Every yield
    // reaches the sink; with none, the values are not built.)
    // Its permission mode is `initialAppState`'s (`:544-545`), the one the ask
    // started with, whatever the input's command did to the store since.
    let initial_permission_mode = initial_state.tool_permission_context.mode;
    // `:529-538`: skills and cache-only plugins, loaded side by side, so
    // headless startup does not block on the network. Command loading awaits
    // the plugin readers on this executor (A4), hence `spawn_blocking`; a
    // rejected plugin load fails the ask as `Promise.all` does.
    let init_skills_and_plugins = if output_sink.is_some() {
        let cwd = crate::utils::cwd::get_cwd();
        let skills_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        let (skills, plugins) = tokio::join!(
            tokio::task::spawn_blocking(move || {
                skills_async_context
                    .sync_scope(|| crate::commands::get_slash_command_tool_skills(&cwd))
            }),
            crate::utils::plugins::plugin_loader::load_all_plugins_cache_only(),
        );
        // `getSlashCommandToolSkills` catches its own failure
        // (`commands.ts:600-606`): skills are non-critical.
        let skills = skills.unwrap_or_else(|error| {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            crate::utils::debug::log_for_debugging(
                "Returning empty skills array due to load failure",
            );
            Vec::new()
        });
        let loaded = plugins
            .map(|plugins| (skills, plugins.enabled))
            .map_err(|error| error.to_string());
        match loaded {
            Ok(loaded) => Some(loaded),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let emit_init = |context: &crate::tool::ToolUseContext| {
        if let Some((skills, plugins)) = &init_skills_and_plugins {
            let init = crate::utils::messages::system_init::build_system_init_message(
                crate::utils::messages::system_init::SystemInitInputs {
                    tools: &context.tools,
                    mcp_clients: &context.mcp_clients,
                    model: &main_loop_model,
                    permission_mode: initial_permission_mode,
                    commands: &context.commands,
                    agents: &context.agent_definitions.active_agents,
                    skills,
                    plugins,
                    fast_mode: initial_state.fast_mode,
                },
            );
            emit_output(output_sink, init);
        }
    };
    let Some(mut base) = submitted.query_params else {
        emit_init(&context_before_input);
        if let Some(active_abort) = active_abort {
            let mut state = active_abort
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.abort_controller = None;
            state.starting_query = false;
            state.pending_abort = None;
        }
        // CC `QueryEngine.ts:556-606` (`!shouldQuery`): the input's local
        // output reaches the caller.
        if output_sink.is_some() {
            for value in messages_from_user_input
                .iter()
                .filter_map(local_command_output_value)
            {
                emit_output(output_sink, value);
            }
        }
        // `:608-616`: the history stays with the engine and is recorded — a
        // resumed seed and this session's startup hook rows included — so
        // later asks still build on it. Awaited even under `--bare`.
        record_transcript(messages.iter())?;
        flush_if_eager().await?;
        // `:618-638`.
        let frame = ResultFrame {
            started,
            num_turns: messages.len() as i64 - 1,
            stop_reason: None,
            usage: &total_usage,
            permission_denials: &permission_denials,
            fast_mode,
        };
        emit_output(
            output_sink,
            frame.success(false, submitted.result_text.unwrap_or_default(), None),
        );
        return Ok(());
    };
    base.tool_use_context.main_loop_model = Some(main_loop_model.clone());
    emit_init(&base.tool_use_context);
    if let Some(active_abort) = active_abort {
        let controller = base.tool_use_context.abort_controller.clone();
        let pending = {
            let mut state = active_abort
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.abort_controller = Some(controller.clone());
            state.starting_query = false;
            state.pending_abort.take()
        };
        apply_pending_abort(&controller, pending);
    }
    // CC `QueryEngine.ts:466-474`: what this ask acknowledges — the submitted
    // users a person wrote (not meta, no tool result,
    // `selectableUserMessagesFilter`). Compact boundaries join CC's set but
    // its ack loop yields only users (`:735-750`), so they change nothing
    // here. The acknowledgment goes out once the first recordable message
    // the query yields is recorded (`:739-750`).
    let replay_acks = if output_sink.is_some() && config.replay_user_messages {
        // The submitted message is the one under the turn's id
        // (`processTextPrompt.ts:89-94` `createUserMessage({ content: input,
        // uuid })`); the image metadata message after it has its own.
        messages_from_user_input
            .iter()
            .filter_map(|message| match message {
                Message::User(user) if replayable_user_message(message) => Some(replay_ack_value(
                    user,
                    submitted_content
                        .as_ref()
                        .filter(|_| user.uuid == base.turn_id),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut acknowledged = replay_acks.is_empty();
    let context = base.tool_use_context;
    // Maps to CC `QueryEngine.ts:641-654`: every selectable user message from
    // the input is snapshotted under its own id. SDK checkpointing is opt-in
    // through `file_history_enabled()` and only runs for persisted sessions.
    if crate::utils::env_utils::is_cometix_write_enabled()
        && crate::utils::file_history::file_history_enabled()
        && crate::utils::session_storage::is_session_write_enabled()
    {
        // CC `:645-652`: an updater over the engine's `setAppState`.
        let update_file_history_state = crate::tool::UpdateFileHistoryState::from_set_app_state(
            context.app_store.store_for_set_app_state(),
        );
        for row in &base.messages {
            let crate::types::message::RenderableMessageKind::User { message } = &row.kind else {
                continue;
            };
            if crate::components::message_selector::selectable_user_messages_filter(
                &crate::types::message::Message::User(message.clone()),
            ) {
                crate::utils::file_history::file_history_make_snapshot(
                    &update_file_history_state,
                    &message.uuid,
                )
                .await;
            }
        }
    }
    // CC `QueryEngine.ts:657-673`: what the results read. The usage is the
    // stream's (`message_start` resets, `message_delta` updates,
    // `message_stop` adds to the ask's total); the stop reason is the last
    // one a message or a `message_delta` carried; the turn count starts at 1
    // and adds every user message the query yields; the error watermark
    // scopes `error_during_execution`'s errors to this turn.
    let mut current_message_usage = crate::services::api::logging::EMPTY_USAGE;
    let mut turn_count: i64 = 1;
    let mut structured_output_from_tool: Option<serde_json::Value> = None;
    let mut last_stop_reason: Option<String> = None;
    let error_log_watermark = crate::utils::log::get_in_memory_errors().pop();
    let initial_structured_output_calls = if structured_required {
        crate::utils::messages::count_tool_calls(
            messages,
            crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME,
        )
    } else {
        0
    };
    // The queries this ask has run; the Stop-hook stand-in below bounds them.
    let mut attempt = 0usize;
    // How the ask ended before the query finished: CC's `yield {result};
    // return` inside the loop, or its throw.
    let mut ended: Option<Result<serde_json::Value, String>> = None;
    let mut terminal_reason = String::new();

    loop {
        attempt += 1;
        terminal_reason.clear();
        let params = crate::query::QueryParams {
            turn_id: uuid::Uuid::new_v4().to_string(),
            input: if messages.is_empty() {
                base.input.clone()
            } else {
                String::new()
            },
            messages: if messages.is_empty() {
                base.messages.clone()
            } else {
                Vec::new()
            },
            model_messages: messages.clone(),
            query_source: crate::constants::query_source::QuerySource::Sdk,
            // `getCurrentTurnTokenBudget()` (query.ts:1312) is snapshotted
            // only by REPL (REPL.tsx:3903-3907), so a QueryEngine turn carries
            // no budget even under `feature('TOKEN_BUDGET')`.
            token_budget: None,
            // `--task-budget` is `Number(value)`, a positive integer once
            // `validate_headless_options` has accepted it; past u64 the
            // integer total saturates.
            task_budget: config
                .task_budget
                .as_deref()
                .map(js_string_to_number)
                .filter(|total| total.is_finite() && *total > 0.0)
                .map(|total| crate::services::api::claude::TaskBudget {
                    total: total as u64,
                    remaining: None,
                })
                .or_else(|| base.task_budget.clone()),
            // `--max-turns` is `.argParser(Number)` with no check, and
            // `query.ts:1705` stops when `maxTurns && nextTurnCount >
            // maxTurns`: NaN and 0 set no limit, and since the turn count is
            // a positive integer any other Number caps the same turns as its
            // floor (0 for a negative one). Past u32 it saturates.
            max_turns: match config.max_turns.as_deref() {
                Some(value) => {
                    let turns = js_string_to_number(value);
                    (!turns.is_nan() && turns != 0.0).then(|| turns.max(0.0).floor() as u32)
                }
                None => base.max_turns,
            },
            fallback_model: fallback_model.clone(),
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context: context.clone(),
            system_prompt: system_prompt.clone(),
            user_context: user_context.clone(),
            system_context: system_context.clone(),
        };
        // A4: the native query constructor synchronously hydrates empty tool
        // pools before starting its actor. Let the published process executor
        // keep driving plugin readers during that fallback. Preserve the
        // async-context stores spawn_query captures for the actor before
        // crossing the boundary (PORTING A5).
        // CC consumes the query with `for await` (`QueryEngine.ts:675`): the
        // generator advances only once the engine has handled its last
        // yield, a return closes it, and what it throws is the ask's throw.
        let query_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        let handle = match tokio::task::spawn_blocking(move || {
            query_async_context.sync_scope(|| crate::query::spawn_query_generator(params, deps))
        })
        .await
        {
            Ok(handle) => handle,
            Err(error) => return Err(error.to_string()),
        };

        while let Ok(event) = handle.events.recv().await {
            let mut user_message = false;
            match event {
                // CC `QueryEngine.ts:788-828`.
                QueryEvent::Stream(crate::types::message::StreamEvent::ApiEvent {
                    event, ..
                }) => {
                    use crate::services::api::claude::{accumulate_usage, update_usage};
                    use crate::services::api::logging::EMPTY_USAGE;
                    match event.get("type").and_then(serde_json::Value::as_str) {
                        Some("message_start") => {
                            current_message_usage = update_usage(
                                &EMPTY_USAGE,
                                event
                                    .pointer("/message/usage")
                                    .and_then(serde_json::Value::as_object),
                            );
                        }
                        Some("message_delta") => {
                            current_message_usage = update_usage(
                                &current_message_usage,
                                event.get("usage").and_then(serde_json::Value::as_object),
                            );
                            // The streamed assistant is yielded with no stop
                            // reason; the real one arrives here.
                            if let Some(stop_reason) = event
                                .pointer("/delta/stop_reason")
                                .and_then(serde_json::Value::as_str)
                            {
                                last_stop_reason = Some(stop_reason.to_string());
                            }
                        }
                        Some("message_stop") => {
                            total_usage = accumulate_usage(&total_usage, &current_message_usage);
                        }
                        _ => {}
                    }
                    if output_sink.is_some() && config.include_partial_messages {
                        emit_output(
                            output_sink,
                            serde_json::json!({
                                "type": "stream_event",
                                "event": event,
                                "session_id": crate::bootstrap::state::get_session_id(),
                                "parent_tool_use_id": null,
                                "uuid": uuid::Uuid::new_v4().to_string(),
                            }),
                        );
                    }
                }
                // C3c-3: `Message` carries a whole model message (the seam's
                // CC yield); the headless engine consumes it exactly like the
                // history-only `ModelMessage` transport (no row projection).
                QueryEvent::Message(message) | QueryEvent::ModelMessage(message) => {
                    // `:761-767`: a synthetic assistant arrives with its stop
                    // reason already set.
                    if let Message::Assistant(assistant) = &message {
                        if let Some(stop_reason) = &assistant.stop_reason {
                            last_stop_reason = serde_json::to_value(stop_reason)
                                .ok()
                                .and_then(|value| value.as_str().map(str::to_string));
                        }
                    }
                    user_message = matches!(message, Message::User(_));
                    // `:753-755`.
                    if user_message {
                        turn_count += 1;
                    }
                    let attachment = match &message {
                        Message::Attachment(attachment) => Some(attachment.attachment.clone()),
                        _ => None,
                    };
                    let values = if output_sink.is_some() {
                        query_message_sdk_values(&message)
                    } else {
                        Vec::new()
                    };
                    let queued_command_replay = match &message {
                        Message::Attachment(attachment)
                            if output_sink.is_some() && config.replay_user_messages =>
                        {
                            queued_command_replay_value(attachment)
                        }
                        _ => None,
                    };
                    let recordable = is_recordable_query_message(&message);
                    if let Err(error) = push_query_message(messages, &mut turn_start, message) {
                        ended = Some(Err(error));
                        break;
                    }
                    if recordable && !acknowledged {
                        acknowledged = true;
                        for ack in &replay_acks {
                            emit_output(output_sink, ack.clone());
                        }
                    }
                    for value in values {
                        emit_output(output_sink, value);
                    }
                    if let Some(replay) = queued_command_replay {
                        emit_output(output_sink, replay);
                    }
                    match attachment {
                        // `:837-840`: the last StructuredOutput call wins.
                        Some(crate::types::message::Attachment::StructuredOutput { data }) => {
                            structured_output_from_tool = Some(data);
                        }
                        // `:841-873`: the query's max-turns signal ends the ask.
                        // The attachment's `maxTurns` is the `--max-turns`
                        // Number itself; the Rust one is the turn cap the
                        // query derived from it, so the text reads the option.
                        Some(crate::types::message::Attachment::MaxTurnsReached {
                            max_turns,
                            turn_count: reached,
                        }) => {
                            let max_turns = config.max_turns.as_deref().map_or_else(
                                || max_turns.to_string(),
                                |value| {
                                    crate::utils::zod::javascript_number_to_string(
                                        js_string_to_number(value),
                                    )
                                },
                            );
                            ended = Some(flush_if_eager().await.map(|()| {
                                ResultFrame {
                                    started,
                                    num_turns: i64::from(reached),
                                    stop_reason: last_stop_reason.as_deref(),
                                    usage: &total_usage,
                                    permission_denials: &permission_denials,
                                    fast_mode,
                                }
                                .error(
                                    "error_max_turns",
                                    vec![format!("Reached maximum number of turns ({max_turns})")],
                                )
                            }));
                            break;
                        }
                        _ => {}
                    }
                }
                // CC claude.ts:2229-2248 / QueryEngine.ts:718-726: the last
                // per-block assistant is mutated in place after message_delta,
                // and the transcript record CC fired without awaiting
                // serializes it lazily, so both see the final values. Rust
                // patches the history copy here and the queued record before
                // its 100 ms drain (the REPL does the same, `repl.rs`
                // `AssistantDelta`). The result's usage and stop reason come
                // from the stream events, as CC's do.
                QueryEvent::AssistantDelta {
                    uuid,
                    stop_reason,
                    usage,
                } => {
                    if let Some(Message::Assistant(assistant)) = messages
                        .iter_mut()
                        .rev()
                        .find(|message| message.uuid() == uuid.as_str())
                    {
                        assistant.stop_reason = stop_reason.clone();
                        assistant.usage = usage.clone();
                    }
                    if let Err(error) =
                        crate::utils::session_storage::apply_assistant_delta_to_queued_record(
                            &uuid,
                            stop_reason,
                            usage,
                        )
                    {
                        crate::utils::debug::log_for_debugging(&format!(
                            "Failed to record assistant delta: {error}"
                        ));
                    }
                }
                // `:771-783`: a tool's progress message joins the history,
                // recorded inline (the writer drops progress), and goes out
                // through `normalizeMessage`. The port's tools send the
                // payload; the message is made as `toolExecution.ts:549-555`
                // makes it.
                QueryEvent::ToolProgress(progress) => {
                    if let Some(progress) =
                        crate::services::tools::tool_execution::tool_progress_message(progress)
                    {
                        let message = Message::Progress(progress);
                        let values = if output_sink.is_some() {
                            query_message_sdk_values(&message)
                        } else {
                            Vec::new()
                        };
                        if let Err(error) = push_query_message(messages, &mut turn_start, message) {
                            ended = Some(Err(error));
                            break;
                        }
                        for value in values {
                            emit_output(output_sink, value);
                        }
                    }
                }
                // `:959-968`: yielded as it is, neither kept nor recorded.
                QueryEvent::ToolUseSummary(summary) => {
                    emit_output(
                        output_sink,
                        serde_json::json!({
                            "type": "tool_use_summary",
                            "summary": summary.summary,
                            "preceding_tool_use_ids": summary.preceding_tool_use_ids,
                            "session_id": crate::bootstrap::state::get_session_id(),
                            "uuid": summary.uuid,
                        }),
                    );
                }
                // The API error's category travels on the assistant error
                // message the query also yields (`normalize_message`); the
                // result reads that message, as CC's does.
                // An error that escaped the query loop is what the generator
                // throws: it passes through `yield*` and out of the ask
                // (`query.ts:231-234`).
                QueryEvent::Terminal(terminal) => {
                    match terminal.exception {
                        Some(exception) => ended = Some(Err(exception)),
                        None => terminal_reason = terminal.reason,
                    }
                    break;
                }
                _ => {}
            }
            // `:971-1047`, after every message.
            if let Some((subtype, error)) = ask_limit_reached(
                config,
                messages,
                user_message,
                structured_required.then_some(initial_structured_output_calls),
            ) {
                ended = Some(flush_if_eager().await.map(|()| {
                    ResultFrame {
                        started,
                        num_turns: turn_count,
                        stop_reason: last_stop_reason.as_deref(),
                        usage: &total_usage,
                        permission_denials: &permission_denials,
                        fast_mode,
                    }
                    .error(subtype, vec![error])
                }));
                break;
            }
            // The `for await`'s next step: only now may the query run past
            // the yield it is suspended at.
            if let Some(resume) = &handle.resume {
                resume.advance();
            }
        }
        // Finished or not, the query is done with. A `return` out of the `for
        // await` closes the generator (`AsyncGenerator.return`): it runs no
        // further, and no abort signal is set.
        if let Some(resume) = &handle.resume {
            resume.close();
        }
        handle.events.close();
        if ended.is_some() {
            break;
        }

        // L1 stand-in for CC's Stop-hook enforcement. `QueryEngine.ts:330-333`
        // registers `registerStructuredOutputEnforcement`, a Stop function
        // hook (`hookHelpers.ts:70-83`): when the model stops on its own (not
        // on an API error) and the messages hold no successful
        // StructuredOutput call, the hook blocks, and `stopHooks.ts:257-263`
        // yields its feedback as a meta user message the query goes on from
        // (`query.ts:1282-1305`). Function hooks now run on Stop
        // (`lifecycle::execute_stop_hooks`), but this engine does not register
        // `hook_helpers::register_structured_output_enforcement` yet (pending
        // its own batch), so it adds that message and runs the query again,
        // handling it as any user message the query yields: a turn, recorded,
        // sent, and checked against the limits.
        //
        // CC sets no bound on these stops. The stand-in stops at the retry
        // limit and ends as that limit does (Rust-only); a limit of zero or
        // less is reached by CC's own check at the first nudge.
        let stopped_on_api_error = matches!(
            messages.last(),
            Some(Message::Assistant(assistant))
                if assistant.identity().is_some_and(|identity| identity.is_api_error_message)
        );
        if structured_output_enforced
            && terminal_reason == "completed"
            && !stopped_on_api_error
            && !crate::utils::hooks::hook_helpers::has_successful_tool_call(
                messages,
                crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME,
            )
        {
            let max_retries = max_structured_output_retries();
            if max_retries > 0.0 && attempt as f64 >= max_retries {
                ended = Some(flush_if_eager().await.map(|()| {
                    ResultFrame {
                        started,
                        num_turns: turn_count,
                        stop_reason: last_stop_reason.as_deref(),
                        usage: &total_usage,
                        permission_denials: &permission_denials,
                        fast_mode,
                    }
                    .error(
                        "error_max_structured_output_retries",
                        vec![structured_output_retries_error(max_retries)],
                    )
                }));
                break;
            }
            let nudge = Message::User(crate::utils::messages::create_user_message_with_meta(
                crate::services::hooks::get_stop_hook_message(
                    &crate::services::hooks::HookBlockingError {
                        blocking_error: format!(
                            "You MUST call the {} tool to complete this request. Call this tool now.",
                            crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME
                        ),
                        command: "function".to_string(),
                    },
                ),
                true,
            ));
            turn_count += 1;
            let values = if output_sink.is_some() {
                query_message_sdk_values(&nudge)
            } else {
                Vec::new()
            };
            if let Err(error) = push_query_message(messages, &mut turn_start, nudge) {
                ended = Some(Err(error));
                break;
            }
            // CC's nudge is a user message the query yields, so it too is
            // where the acknowledgment goes out if nothing came before.
            if !acknowledged {
                acknowledged = true;
                for ack in &replay_acks {
                    emit_output(output_sink, ack.clone());
                }
            }
            for value in values {
                emit_output(output_sink, value);
            }
            if let Some((subtype, error)) = ask_limit_reached(
                config,
                messages,
                true,
                Some(initial_structured_output_calls),
            ) {
                ended = Some(flush_if_eager().await.map(|()| {
                    ResultFrame {
                        started,
                        num_turns: turn_count,
                        stop_reason: last_stop_reason.as_deref(),
                        usage: &total_usage,
                        permission_denials: &permission_denials,
                        fast_mode,
                    }
                    .error(subtype, vec![error])
                }));
                break;
            }
            continue;
        }
        break;
    }

    if let Some(active_abort) = active_abort {
        let mut state = active_abort
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.abort_controller = None;
        state.starting_query = false;
        state.pending_abort = None;
    }
    let result = match ended {
        Some(ended) => ended?,
        None => {
            // `:1051-1060`: the last assistant or user message of `messages`
            // — stop hooks can leave progress or attachments after it.
            let result = transcript_view(messages, turn_start)
                .filter(|message| matches!(message, Message::Assistant(_) | Message::User(_)))
                .last();
            // `:1064-1068`.
            let (ede_result_type, ede_last_content_type) = match result {
                None => ("undefined", "n/a".to_string()),
                Some(Message::Assistant(assistant)) => (
                    "assistant",
                    assistant
                        .last_content_block()
                        .and_then(crate::utils::query_helpers::assistant_content_value)
                        .and_then(|block| block["type"].as_str().map(str::to_string))
                        .unwrap_or_else(|| "none".to_string()),
                ),
                Some(_) => ("user", "n/a".to_string()),
            };
            // `:1069-1080`: buffered writes are flushed before the result
            // only when the host kills the process right after it; otherwise
            // the write queue's timer and the exit cleanup drain them.
            flush_if_eager().await?;
            let frame = ResultFrame {
                started,
                num_turns: turn_count,
                stop_reason: last_stop_reason.as_deref(),
                usage: &total_usage,
                permission_denials: &permission_denials,
                fast_mode,
            };
            if !crate::utils::query_helpers::is_result_successful(
                result,
                last_stop_reason.as_deref(),
            ) {
                // `:1082-1117`: what `isResultSuccessful` checked, then this
                // turn's in-memory errors — everything after the watermark,
                // or the whole buffer when the watermark has rotated out.
                let errors = crate::utils::log::get_in_memory_errors();
                let start = error_log_watermark
                    .as_ref()
                    .and_then(|watermark| errors.iter().rposition(|error| error == watermark))
                    .map_or(0, |index| index + 1);
                let mut ede = vec![format!(
                    "[ede_diagnostic] result_type={ede_result_type} last_content_type={ede_last_content_type} stop_reason={}",
                    last_stop_reason.as_deref().unwrap_or("null")
                )];
                ede.extend(errors[start..].iter().map(|error| error.error.clone()));
                frame.error("error_during_execution", ede)
            } else {
                // `:1120-1133`: the last block's text unless it is one of the
                // synthetic messages, and `is_error` from the API error flag.
                let (text_result, is_api_error) = match result {
                    Some(Message::Assistant(assistant)) => (
                        match assistant.last_content_block() {
                            Some(AssistantContent::Text(text))
                                if !crate::utils::messages::SYNTHETIC_MESSAGES
                                    .contains(&text.as_str()) =>
                            {
                                text.text.clone()
                            }
                            _ => String::new(),
                        },
                        assistant
                            .identity()
                            .is_some_and(|identity| identity.is_api_error_message),
                    ),
                    _ => (String::new(), false),
                };
                frame.success(is_api_error, text_result, structured_output_from_tool)
            }
        }
    };
    emit_output(output_sink, result);
    Ok(())
}

/// CC `QueryEngine.ts:466-473`: a submitted message the ask acknowledges — a
/// user message, not meta, with no tool result, that
/// `selectableUserMessagesFilter` keeps (`MessageSelector.tsx:895-940`: no
/// first-block tool_result, synthetic text, compact summary, transcript-only
/// envelope or non-user-authored tag; meta-ness rides the port's first
/// block).
fn replayable_user_message(message: &Message) -> bool {
    let Message::User(user) = message else {
        return false;
    };
    let has_tool_use_result = user.content.iter().any(|block| {
        matches!(
            block,
            crate::types::message::UserContent::ToolResult(result)
                if result.tool_use_result.is_some()
        )
    });
    !has_tool_use_result
        && crate::components::message_selector::selectable_user_messages_filter(message)
}

/// CC `QueryEngine.ts:874-890`: with replay on, a `queued_command` attachment
/// goes out as the user message it queued — `{role: 'user', content:
/// attachment.prompt}` under the queued command's uuid (`source_uuid ||
/// message.uuid`) and the attachment's timestamp.
fn queued_command_replay_value(
    attachment: &crate::types::message::AttachmentMessage,
) -> Option<serde_json::Value> {
    let crate::types::message::Attachment::QueuedCommand {
        prompt,
        source_uuid,
        ..
    } = &attachment.attachment
    else {
        return None;
    };
    let uuid = source_uuid
        .as_deref()
        .filter(|uuid| !uuid.is_empty())
        .unwrap_or(&attachment.uuid);
    Some(serde_json::json!({
        "type": "user",
        "message": {"role": "user", "content": prompt},
        "session_id": crate::bootstrap::state::get_session_id(),
        "parent_tool_use_id": null,
        "uuid": uuid,
        "timestamp": serde_json::to_value(attachment.timestamp).unwrap_or_default(),
        "isReplay": true,
    }))
}

/// CC `QueryEngine.ts:739-748`: `{type: 'user', message: msgToAck.message,
/// session_id, parent_tool_use_id: null, uuid, timestamp, isReplay: true}`.
/// `message` is the message as `createUserMessage` made it, `{role, content}`
/// (`messages.ts:504-507`): for the submitted prompt, the value it was
/// created from (`submitted_content`); otherwise read back from the port's
/// blocks — a lone text block without other keys was a string content (one
/// with them can only have come from an array).
fn replay_ack_value(
    user: &crate::types::message::UserMessage,
    submitted_content: Option<&serde_json::Value>,
) -> serde_json::Value {
    let content = submitted_content
        .cloned()
        .unwrap_or_else(|| match user.content.as_slice() {
            [crate::types::message::UserContent::Text(text)] if text.rest.is_empty() => {
                serde_json::Value::String(text.text.clone())
            }
            blocks => serde_json::Value::Array(
                blocks
                    .iter()
                    .map(crate::utils::query_helpers::user_content_value)
                    .collect(),
            ),
        });
    let message = serde_json::json!({ "role": "user", "content": content });
    let mut ack = serde_json::Map::new();
    ack.insert("type".into(), "user".into());
    ack.insert("message".into(), message);
    ack.insert(
        "session_id".into(),
        crate::bootstrap::state::get_session_id().into(),
    );
    ack.insert("parent_tool_use_id".into(), serde_json::Value::Null);
    ack.insert("uuid".into(), user.uuid.clone().into());
    ack.insert(
        "timestamp".into(),
        serde_json::to_value(user.timestamp).unwrap_or_default(),
    );
    ack.insert("isReplay".into(), true.into());
    ack.into()
}

/// CC `QueryEngine.ts:687-692`: the messages the ask records — assistant,
/// user, and compact boundaries.
fn is_recordable_query_message(message: &Message) -> bool {
    matches!(
        message,
        Message::Assistant(_)
            | Message::User(_)
            | Message::System(crate::types::message::SystemMessage::CompactBoundary { .. })
    )
}

/// Maps to: CC `QueryEngine.ts:274-276` `initialMainLoopModel`:
/// `userSpecifiedModel ? parseUserSpecifiedModel(userSpecifiedModel) :
/// getMainLoopModel()`. `userSpecifiedModel` is print's
/// `activeUserSpecifiedModel`: the launch `effectiveModel`
/// ([`QueryEngineConfig::user_specified_model`]), then what `set_model` and
/// `apply_flag_settings` set. Parsed as given, it does not pass the
/// `availableModels` check `getMainLoopModel()` applies, as in CC.
fn initial_main_loop_model(overrides: &QueryEngineOverrides) -> String {
    overrides
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .map(crate::utils::model::model::parse_user_specified_model)
        .unwrap_or_else(crate::utils::model::model::get_main_loop_model)
}

/// An ask's tool pool — the launch tools and `cli/print.rs#build_all_tools`
/// (CC `print.ts:1474-1500`) — built off the single-thread process executor,
/// for each ask and for `get_context_usage`.
///
/// Both halves re-enter `get_tools`, which renders the eager tool registry
/// (Agent's schema goes through `block_on_from_sync`); on the current-thread
/// runtime the headless entrypoint runs on, doing that inline deadlocks the
/// first query, hence `spawn_blocking` for each (pinned by
/// `first_local_query_without_sdk_initialize_keeps_process_executor_live`).
///
/// The Rust engine derives from `CliConfig` what CC threads through three
/// layers, so the two upstream owners are called here rather than copied:
///   main.tsx:2755-2785  -> `crate::main::build_headless_tools` (the `tools`
///                          argument, incl. the argv `--json-schema` tool)
///   print.ts:1474-1500  -> `crate::cli::print::build_all_tools`
///                          (`assembleToolPool` + `mergeAndFilterTools`,
///                          plus the init-control schema tool)
/// `tool_schema` reaches exactly one of them: argv → main.tsx (sorted into the
/// built-ins), init → print.ts (appended after the sort).
async fn build_all_tools_off_executor(
    tool_schema: Option<serde_json::Value>,
    tool_schema_from_init: bool,
    permission_context: crate::tool::ToolPermissionContext,
    mcp_tools: Vec<crate::types::tools::Tool>,
) -> Result<Vec<crate::types::tools::Tool>, String> {
    let (argv_json_schema, init_json_schema) = if tool_schema_from_init {
        (None, tool_schema)
    } else {
        (tool_schema, None)
    };
    let tool_permission = permission_context.clone();
    let launch_tools = tokio::task::spawn_blocking(move || {
        crate::main::build_headless_tools(&tool_permission, argv_json_schema.as_ref())
    })
    .await
    .map_err(|error| error.to_string())?;
    // CC main.tsx:2781-2801 / print.ts:1494-1497: an invalid schema means the
    // tool is silently absent — creation failure never fails the query itself.
    let init_schema_tool = init_json_schema.and_then(|schema| {
        crate::tools::synthetic_output_tool::create_synthetic_output_tool(schema).ok()
    });
    tokio::task::spawn_blocking(move || {
        crate::cli::print::build_all_tools(
            &launch_tools,
            &permission_context,
            &mcp_tools,
            init_schema_tool,
        )
    })
    .await
    .map_err(|error| error.to_string())
}

/// The `thinkingConfig` option `runHeadless` receives: CC computes it once in
/// `main.tsx:3515-3541` for both launches and passes that value on
/// (`main.tsx:3944`), so `--thinking`, `MAX_THINKING_TOKENS` and
/// `--max-thinking-tokens` resolve exactly as for the REPL.
fn resolve_thinking(
    settings: &crate::utils::settings::SettingsJson,
    config: &CliConfig,
) -> crate::utils::thinking::ThinkingConfig {
    crate::main::resolve_thinking_launch(settings, config).config
}

/// CC `QueryEngine.ts:278-282` `initialThinkingConfig`, evaluated on every
/// submit: `thinkingConfig` (print's `options.thinkingConfig`, see
/// `QueryEngineOverrides::thinking`) when set, else adaptive unless
/// `shouldEnableThinkingByDefault()` is false.
fn initial_thinking_config(
    thinking: &Option<Option<crate::utils::thinking::ThinkingConfig>>,
    settings: &crate::utils::settings::SettingsJson,
    config: &CliConfig,
) -> crate::utils::thinking::ThinkingConfig {
    use crate::utils::thinking::ThinkingConfig;
    match thinking {
        None => resolve_thinking(settings, config),
        Some(Some(thinking)) => thinking.clone(),
        Some(None) => {
            if crate::utils::thinking::should_enable_thinking_by_default(settings) {
                ThinkingConfig::Adaptive
            } else {
                ThinkingConfig::Disabled
            }
        }
    }
}

/// The `(customSystemPrompt, appendSystemPrompt)` pair the engine sees
/// (`QueryEngine.ts:141-142`).
///
/// Two owners feed it and this only decides precedence:
/// * the SDK `initialize` request may override either half
///   (`print.ts:4369-4375` `options.systemPrompt = request.systemPrompt`
///   / `options.appendSystemPrompt = request.appendSystemPrompt`) — held in
///   [`QueryEngineOverrides`] and taken first;
/// * otherwise the argv value, whose files print read at launch
///   (`main.tsx:2108-2170`, `crate::cli::print::run`) — the engine never
///   opens them.
///
/// Shared by [`resolve_system_prompt`] (prompt assembly) and [`run_query`]
/// (the `ToolUseContext` options, `QueryEngine.ts:360-361`), so both read the
/// same strings.
fn resolve_system_prompt_overrides(
    config: &CliConfig,
    overrides: &QueryEngineOverrides,
) -> (Option<String>, Option<String>) {
    (
        overrides
            .system_prompt
            .clone()
            .or_else(|| config.system_prompt.clone()),
        overrides
            .append_system_prompt
            .clone()
            .or_else(|| config.append_system_prompt.clone()),
    )
}

fn resolve_system_prompt(
    config: &CliConfig,
    model: &str,
    tools: &[crate::types::tools::Tool],
    additional_working_directories: &[String],
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
    overrides: &QueryEngineOverrides,
) -> Result<
    (
        Vec<String>,
        std::collections::BTreeMap<String, String>,
        std::collections::BTreeMap<String, String>,
    ),
    String,
> {
    let (custom, append) = resolve_system_prompt_overrides(config, overrides);
    // Maps to: CC `QueryEngine.ts:287-300` and `queryContext.ts:44-74`.
    let (default_system_prompt, user_context, system_context) =
        crate::utils::query_context::fetch_system_prompt_parts(
            tools,
            model,
            additional_working_directories,
            mcp_clients,
            custom.as_deref(),
        );
    // Maps to CC QueryEngine.ts:316-325: explicit custom prompts can opt into
    // memory mechanics; place it after custom copy and before appended policy.
    let memory_mechanics_prompt =
        if custom.is_some() && crate::memdir::paths::has_auto_mem_path_override() {
            crate::memdir::memdir::load_memory_prompt()
        } else {
            None
        };
    let mut prompt = custom
        .map(|prompt| vec![prompt])
        .unwrap_or(default_system_prompt);
    if let Some(memory) = memory_mechanics_prompt.filter(|value| !value.is_empty()) {
        prompt.push(memory);
    }
    if let Some(append) = append.filter(|value| !value.is_empty()) {
        prompt.push(append);
    }
    Ok((prompt, user_context, system_context))
}

/// `QueryEngine.ts:971-1047`, after each message: the ask's spend against
/// `--max-budget-usd` (`Number(value)`, `main.tsx:1450-1460`), then, at a
/// user message while a schema is in force (`initial_structured_output_calls`
/// is the count the ask started from), the StructuredOutput calls this ask
/// has made against the retry limit. A compaction can drop earlier calls from
/// `mutableMessages`, which CC lets the count go negative for. Returns the
/// error result's subtype and error.
fn ask_limit_reached(
    config: &CliConfig,
    messages: &[Message],
    user_message: bool,
    initial_structured_output_calls: Option<usize>,
) -> Option<(&'static str, String)> {
    if let Some(max_budget_usd) = config
        .max_budget_usd
        .as_deref()
        .map(js_string_to_number)
        .filter(|amount| !amount.is_nan())
    {
        if crate::cost_tracker::get_total_cost() >= max_budget_usd {
            return Some((
                "error_max_budget_usd",
                format!(
                    "Reached maximum budget (${})",
                    crate::utils::zod::javascript_number_to_string(max_budget_usd)
                ),
            ));
        }
    }
    let initial_calls = initial_structured_output_calls.filter(|_| user_message)?;
    let calls_this_query = crate::utils::messages::count_tool_calls(
        messages,
        crate::tools::synthetic_output_tool::SYNTHETIC_OUTPUT_TOOL_NAME,
    ) as f64
        - initial_calls as f64;
    let max_retries = max_structured_output_retries();
    (calls_this_query >= max_retries).then(|| {
        (
            "error_max_structured_output_retries",
            structured_output_retries_error(max_retries),
        )
    })
}

/// `QueryEngine.ts:1011-1014`: `parseInt(MAX_STRUCTURED_OUTPUT_RETRIES ||
/// '5', 10)`, read at each check. NaN never compares true, so CC would retry
/// without end; it takes the default here (deviation, `ENV_REDESIGN` D9).
fn max_structured_output_retries() -> f64 {
    let parsed = js_parse_int(
        crate::utils::process_env::var("MAX_STRUCTURED_OUTPUT_RETRIES")
            .truthy()
            .as_deref()
            .unwrap_or("5"),
        Some(10),
    );
    if parsed.is_nan() { 5.0 } else { parsed }
}

fn structured_output_retries_error(max_retries: f64) -> String {
    format!(
        "Failed to provide valid structured output after {} attempts",
        crate::utils::zod::javascript_number_to_string(max_retries)
    )
}

/// CC `QueryEngine.permissionDenials` (`QueryEngine.ts:188`, `:204`): the
/// denials one ask's `canUseTool` returned, reported on every result. Clones
/// share the list.
#[derive(Clone, Default)]
pub(crate) struct PermissionDenials(Arc<std::sync::Mutex<Vec<serde_json::Value>>>);

impl PermissionDenials {
    /// `QueryEngine.ts:263-267`: `{ tool_name: sdkCompatToolName(tool.name),
    /// tool_use_id, tool_input: input }`.
    fn push(&self, tool_name: &str, tool_use_id: &str, input: &serde_json::Value) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(serde_json::json!({
                "tool_name": crate::utils::messages::system_init::sdk_compat_tool_name(tool_name),
                "tool_use_id": tool_use_id,
                "tool_input": input,
            }));
    }

    pub(crate) fn snapshot(&self) -> Vec<serde_json::Value> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// CC `wrappedCanUseTool` (`QueryEngine.ts:243-271`): the ask's query, and
/// every subagent running on its `canUseTool`, records each result other than
/// `allow`.
///
/// An ask the interrupt ends is a deny in CC: the parent abort rejects the
/// pending SDK request and the `catch` settles `canUseTool` with it
/// (`structuredIO.ts:570-573`, `:639-649`). An interrupted auto-mode
/// classifier comes back unavailable (`yoloClassifier.ts:942-947`,
/// `:1261-1266`), which with `tengu_iron_gate_closed` on — its default, and
/// frozen on here — is a deny too (`permissions.ts:845-867`). Here the SDK
/// request settles the same way, but a query that stops awaiting (the
/// streaming tool path, an agent being backgrounded) drops the call instead,
/// so a call dropped after it started records that deny. A rejection — the `AbortError`
/// `hasPermissionsToUseTool` throws for a turn already aborted
/// (`permissions.ts:1163-1165`) or rethrows from a check it interrupted
/// (`:651-653`, `:1122-1124`, `:1219-1221`) — records nothing, in CC and
/// here.
///
/// CC's engine is always given a `canUseTool`. An engine built without one
/// runs print's bare form (`print.ts:4276-4293`).
pub(crate) fn wrapped_can_use_tool(
    can_use_tool: crate::tool::CanUseToolCallback,
    permission_denials: PermissionDenials,
) -> crate::tool::CanUseToolCallback {
    struct Pending<'a> {
        permission_denials: &'a PermissionDenials,
        tool_name: &'a str,
        tool_use_id: &'a str,
        input: &'a serde_json::Value,
        settled: bool,
    }
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if !self.settled && !std::thread::panicking() {
                self.permission_denials
                    .push(self.tool_name, self.tool_use_id, self.input);
            }
        }
    }
    crate::tool::CanUseToolCallback::new_async_fallible(
        move |tool, input, context, assistant_message, tool_use_id, force_decision| {
            let can_use_tool = can_use_tool.clone();
            let permission_denials = permission_denials.clone();
            Box::pin(async move {
                let mut pending = Pending {
                    permission_denials: &permission_denials,
                    tool_name: &tool.name,
                    tool_use_id,
                    input,
                    settled: false,
                };
                let result = if can_use_tool.is_some() {
                    can_use_tool
                        .decide_async(
                            tool,
                            input,
                            context,
                            assistant_message,
                            tool_use_id,
                            force_decision,
                        )
                        .await
                        .map(|decision| decision.expect("an installed canUseTool decides"))
                } else {
                    crate::hooks::use_can_use_tool::has_permissions_or_forced(
                        tool,
                        input,
                        context,
                        assistant_message,
                        tool_use_id,
                        force_decision,
                    )
                    .await
                    .into_decision()
                };
                pending.settled = true;
                let decision = result?;
                if !matches!(
                    decision,
                    crate::types::permissions::PermissionDecision::Allow { .. }
                ) {
                    permission_denials.push(&tool.name, tool_use_id, input);
                }
                Ok(decision)
            })
        },
    )
}

/// What every result the QueryEngine yields carries besides its subtype and
/// outcome (`QueryEngine.ts:618-638`, `:851-871`, `:981-1001`, `:1024-1046`,
/// `:1083-1117`, `:1135-1155`).
struct ResultFrame<'a> {
    started: std::time::Instant,
    num_turns: i64,
    stop_reason: Option<&'a str>,
    usage: &'a crate::services::api::logging::NonNullableUsage,
    permission_denials: &'a PermissionDenials,
    /// `getFastModeState`'s arguments; the state is read as the result is
    /// built.
    fast_mode: (&'a str, bool),
}

impl ResultFrame<'_> {
    /// `subtype: 'success'`, keys in CC's order; `structured_output` is left
    /// out when undefined, as `JSON.stringify` leaves it.
    fn success(
        &self,
        is_error: bool,
        result: String,
        structured_output: Option<serde_json::Value>,
    ) -> serde_json::Value {
        let mut value = serde_json::Map::new();
        value.insert("type".into(), "result".into());
        value.insert("subtype".into(), "success".into());
        value.insert("is_error".into(), is_error.into());
        self.insert_durations(&mut value);
        value.insert("num_turns".into(), self.num_turns.into());
        value.insert("result".into(), result.into());
        self.insert_accounting(&mut value);
        if let Some(structured_output) = structured_output {
            value.insert("structured_output".into(), structured_output);
        }
        value.insert("fast_mode_state".into(), self.fast_mode_state().into());
        value.insert("uuid".into(), uuid::Uuid::new_v4().to_string().into());
        value.into()
    }

    /// The `error_*` subtypes, which order their keys differently from
    /// `success` and end with `errors`.
    fn error(&self, subtype: &str, errors: Vec<String>) -> serde_json::Value {
        let mut value = serde_json::Map::new();
        value.insert("type".into(), "result".into());
        value.insert("subtype".into(), subtype.into());
        self.insert_durations(&mut value);
        value.insert("is_error".into(), true.into());
        value.insert("num_turns".into(), self.num_turns.into());
        self.insert_accounting(&mut value);
        value.insert("fast_mode_state".into(), self.fast_mode_state().into());
        value.insert("uuid".into(), uuid::Uuid::new_v4().to_string().into());
        value.insert("errors".into(), errors.into());
        value.into()
    }

    fn fast_mode_state(&self) -> &'static str {
        let (model, fast_mode) = self.fast_mode;
        crate::utils::fast_mode::get_fast_mode_state(Some(model), fast_mode)
    }

    fn insert_durations(&self, value: &mut serde_json::Map<String, serde_json::Value>) {
        value.insert(
            "duration_ms".into(),
            (self.started.elapsed().as_millis() as u64).into(),
        );
        value.insert(
            "duration_api_ms".into(),
            crate::cost_tracker::get_total_api_duration().into(),
        );
    }

    /// `stop_reason` through `permission_denials`, the run every subtype
    /// shares (`success` puts `result` before it).
    fn insert_accounting(&self, value: &mut serde_json::Map<String, serde_json::Value>) {
        value.insert("stop_reason".into(), self.stop_reason.into());
        value.insert(
            "session_id".into(),
            crate::bootstrap::state::get_session_id().into(),
        );
        // A JS Number: `0`, not serde's `0.0`.
        value.insert(
            "total_cost_usd".into(),
            crate::utils::zod::js_number_to_json(crate::cost_tracker::get_total_cost()),
        );
        value.insert("usage".into(), sdk_usage_value(self.usage));
        value.insert("modelUsage".into(), model_usage_value());
        value.insert(
            "permission_denials".into(),
            self.permission_denials.snapshot().into(),
        );
    }
}

/// A `NonNullableUsage` as CC serializes it. The Rust type leaves unset what
/// CC's `EMPTY_USAGE` (`services/api/emptyUsage.ts:8-22`) starts as
/// `'standard'`, `''`, `[]` and `'standard'`; `updateUsage` never replaces the
/// tier or the geo (`claude.ts:2955`, `:2983`). The Rust type carries
/// `iterations` as a number, not CC's array, so it is always `[]` here.
pub(crate) fn sdk_usage_value(
    usage: &crate::services::api::logging::NonNullableUsage,
) -> serde_json::Value {
    serde_json::json!({
        "input_tokens": usage.input_tokens,
        "cache_creation_input_tokens": usage.cache_creation_input_tokens,
        "cache_read_input_tokens": usage.cache_read_input_tokens,
        "output_tokens": usage.output_tokens,
        "server_tool_use": {
            "web_search_requests": usage.server_tool_use.web_search_requests,
            "web_fetch_requests": usage.server_tool_use.web_fetch_requests,
        },
        "service_tier": usage.service_tier.as_deref().unwrap_or("standard"),
        "cache_creation": {
            "ephemeral_1h_input_tokens": usage.cache_creation.ephemeral_1h_input_tokens,
            "ephemeral_5m_input_tokens": usage.cache_creation.ephemeral_5m_input_tokens,
        },
        "inference_geo": usage.inference_geo.as_deref().unwrap_or(""),
        "iterations": [],
        "speed": usage.speed.as_deref().unwrap_or("standard"),
    })
}

/// CC `getModelUsage()` as a result's `modelUsage`: each model's stored usage,
/// whose window and output cap were written as it accumulated
/// (`cost-tracker.ts:273-274`), in the order the models were first used.
fn model_usage_value() -> serde_json::Value {
    crate::cost_tracker::get_model_usage()
        .into_iter()
        .map(|(model, usage)| {
            let value = serde_json::json!({
                "inputTokens": usage.input_tokens,
                "outputTokens": usage.output_tokens,
                "cacheReadInputTokens": usage.cache_read_input_tokens,
                "cacheCreationInputTokens": usage.cache_creation_input_tokens,
                "webSearchRequests": usage.web_search_requests,
                "costUSD": crate::utils::zod::js_number_to_json(usage.cost_usd),
                "contextWindow": usage.context_window,
                "maxOutputTokens": usage.max_output_tokens,
            });
            (model, value)
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// `/compact`'s `call` (`commands/compact/compact.ts:40-127`) off the print
/// executor, as the REPL runs it: on a thread of its own with the query
/// actor's 8 MiB stack and a runtime of its own, the caller's async context
/// carried over (PORTING.md A5). The prompt rebuild inside reads the skill
/// catalog, whose cold load waits on the process executor this ask holds.
async fn run_compact_command(
    context: crate::tool::ToolUseContext,
    custom_instructions: String,
) -> Result<crate::commands::compact::compact::CompactCommandResult, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    std::thread::Builder::new()
        .name("cometix-compact".to_string())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => async_context.sync_scope(|| {
                    runtime.block_on(crate::commands::compact::compact::call(
                        context.messages.clone(),
                        &context,
                        &custom_instructions,
                    ))
                }),
                Err(error) => Err(format!("Failed to start compact runtime: {error}")),
            };
            let _ = sender.send(result);
        })
        .map_err(|error| format!("Failed to start compact worker: {error}"))?;
    receiver
        .await
        .map_err(|_| "The compact worker ended without a result".to_string())?
}

/// Maps to: the attachments `processUserInput` reads from `input` and places
/// among its messages, `submitted`: after the prompt's own message
/// (`processUserInput.ts:501-513`, `processTextPrompt.ts:83-99`), or before a
/// prompt command's `command_permissions` (`processSlashCommand.tsx:1222-1252`,
/// which passes `repl_main_thread` here too). `history` is what came before
/// the input, which is what they are measured against.
///
/// The skill listing loads the commands, which waits for the plugin readers
/// on the print executor (A4): the whole pass runs off it, in the ask's async
/// context (PORTING A5).
///
/// CC reads them ahead of the UserPromptSubmit hooks. An input a hook stops
/// (`preventContinuation`) keeps them in the history there, and counts them
/// in `num_turns`; one a hook blocks drops them, with the skills already
/// marked as sent. Here such an input, which queries nothing, reads none.
async fn insert_input_attachments(
    input: &str,
    preceding_blocks: usize,
    tool_use_context: &mut crate::tool::ToolUseContext,
    history: &[Message],
    submitted: &mut Vec<Message>,
) -> Result<(), String> {
    use crate::constants::query_source::QuerySource;
    use crate::utils::attachments::{
        Attachment, append_submitted_input_attachments, submitted_input_text,
    };
    let command_permissions = submitted.iter().position(|message| {
        matches!(
            message,
            Message::Attachment(attachment)
                if matches!(attachment.attachment, Attachment::CommandPermissions { .. })
        )
    });
    let at = command_permissions.unwrap_or(1).min(submitted.len());
    let Some(text) = submitted_input_text(input, &submitted[..at], preceding_blocks) else {
        return Ok(());
    };
    let query_source = match command_permissions {
        Some(_) => QuerySource::Prompt,
        None => QuerySource::Sdk,
    };
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    // The attachments read `history`. The context's own copy of it stays
    // here, out of the copies of the context made for each of them.
    let context_messages = std::mem::take(&mut tool_use_context.messages);
    let mut context = tool_use_context.clone();
    tool_use_context.messages = context_messages;
    let mut messages = history.to_vec();
    let read = tokio::task::spawn_blocking(move || {
        async_context.sync_scope(|| {
            crate::utils::process_runtime::block_on_from_sync(async move {
                let before = messages.len();
                append_submitted_input_attachments(
                    &text,
                    &mut context,
                    &mut messages,
                    &query_source,
                )
                .await;
                (context, messages.split_off(before))
            })
        })
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some((mut context, attachments)) = read else {
        return Err("Unable to initialize input processing runtime".to_string());
    };
    context.messages = std::mem::take(&mut tool_use_context.messages);
    *tool_use_context = context;
    submitted.splice(at..at, attachments);
    Ok(())
}

/// CC `messagesFromUserInput` (`QueryEngine.ts:410-431`), the typed messages
/// `processUserInput` returns, read off the port's rows: users (a tool result
/// without an id stays a row, as wherever a row becomes history), assistants,
/// system rows of every subtype (the row's identity is the message's) and
/// attachments.
fn messages_from_user_input(rows: &[crate::types::message::RenderableMessage]) -> Vec<Message> {
    use crate::types::message::{RenderableMessageKind, UserContent};
    rows.iter()
        .filter_map(|row| match &row.kind {
            RenderableMessageKind::User { message } => {
                let replayable = !message.content.iter().any(|block| {
                    matches!(
                        block,
                        UserContent::ToolResult(tool_result)
                            if tool_result.tool_use_id.0.is_empty()
                    )
                });
                replayable.then(|| Message::User(message.clone()))
            }
            RenderableMessageKind::Assistant { message } => {
                Some(Message::Assistant(message.clone()))
            }
            RenderableMessageKind::System(system) => {
                let mut system = system.clone();
                system.base_mut().uuid = row.uuid.clone();
                Some(Message::System(system))
            }
            RenderableMessageKind::Attachment(attachment) => Some(Message::Attachment(
                crate::types::message::AttachmentMessage {
                    uuid: row.uuid.clone(),
                    timestamp: chrono::Utc::now(),
                    attachment: attachment.clone(),
                    wire_payload: None,
                },
            )),
            RenderableMessageKind::Progress { .. }
            | RenderableMessageKind::GroupedToolUse(_)
            | RenderableMessageKind::CollapsedReadSearch(_) => None,
        })
        .collect()
}

/// CC `QueryEngine.ts:560-606`: what a non-querying input shows the caller.
/// A user message whose content is a string (one text block here) carrying
/// local command output or a compact summary is replayed with its ANSI
/// stripped; a `local_command` system row's output becomes an assistant
/// message; a compact boundary is announced. Nothing else is.
fn local_command_output_value(message: &Message) -> Option<serde_json::Value> {
    use crate::constants::xml::{LOCAL_COMMAND_STDERR_TAG, LOCAL_COMMAND_STDOUT_TAG};
    use crate::types::message::{SystemMessage, UserContent};
    match message {
        Message::User(user) => {
            let [UserContent::Text(content) | UserContent::MetaText(content)] =
                user.content.as_slice()
            else {
                return None;
            };
            let has_output = content.contains(&format!("<{LOCAL_COMMAND_STDOUT_TAG}>"))
                || content.contains(&format!("<{LOCAL_COMMAND_STDERR_TAG}>"));
            if !has_output && !user.is_compact_summary {
                return None;
            }
            let is_meta = matches!(user.content.as_slice(), [UserContent::MetaText(_)]);
            let mut value = serde_json::json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": crate::utils::strip_ansi::strip_ansi(content),
                },
                "session_id": crate::bootstrap::state::get_session_id(),
                "parent_tool_use_id": null,
                "uuid": user.uuid,
                "timestamp": user.timestamp,
                "isReplay": !user.is_compact_summary,
            });
            // `isMeta || isVisibleInTranscriptOnly`: undefined drops out.
            if is_meta || user.is_visible_in_transcript_only {
                value["isSynthetic"] = serde_json::json!(true);
            }
            Some(value)
        }
        Message::System(
            SystemMessage::LocalCommand { .. } | SystemMessage::CompactBoundary { .. },
        ) => system_message_value(message),
        _ => None,
    }
}

/// The SDK messages one message the query loop yields becomes
/// (`QueryEngine.ts:757-969`): an assistant or user message through
/// `normalizeMessage` (`utils::query_helpers::normalize_message`), a system
/// message through its own mapper; the rest yield nothing here.
pub(crate) fn query_message_sdk_values(message: &Message) -> Vec<serde_json::Value> {
    match message {
        // `:761-787`.
        Message::Assistant(_) | Message::User(_) | Message::Progress(_) => {
            crate::utils::query_helpers::normalize_message(message)
        }
        Message::System(_) => system_message_value(message).into_iter().collect(),
        Message::Attachment(_) => Vec::new(),
    }
}

/// A system message's SDK message (CC `QueryEngine.ts:583-604`, `:918-941`):
/// its own mapper.
fn system_message_value(message: &Message) -> Option<serde_json::Value> {
    let Message::System(system) = message else {
        return None;
    };
    let entry = crate::utils::session_storage::system_entry_json(system, message.uuid());
    crate::utils::messages::mappers::to_sdk_messages(&[entry])
        .into_iter()
        .next()
}

/// A launch command table for engine tests: the declared commands, filtered
/// as headless mode filters them.
#[cfg(test)]
pub(crate) fn headless_commands_for_tests() -> Arc<Vec<crate::commands::Command>> {
    Arc::new(crate::main::headless_commands(
        &crate::commands::declared_commands_for_tests(),
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, IsolatedProjectSettings, TEST_ENV_LOCK};

    /// CC print's `'now'` abort (`print.ts:1858-1863`) reaches the
    /// controller print makes before the ask starts (`:2133`): an ask that
    /// has not made its controller yet takes it, reason included, when it
    /// does; between asks nothing waits for the next one. The first abort
    /// wins, as on a controller.
    #[test]
    fn an_abort_before_the_ask_has_a_controller_waits_with_its_reason() {
        let control = QueryEngineControl {
            state: SharedActiveQueryState::default(),
        };
        control.abort_with_reason("interrupt");
        assert!(
            control.state.lock().unwrap().pending_abort.is_none(),
            "no ask is starting"
        );

        control.begin_user();
        control.abort_with_reason("interrupt");
        control.interrupt();
        let pending = control.state.lock().unwrap().pending_abort.take();
        let controller = crate::tool::AbortController::default();
        apply_pending_abort(&controller, pending);
        assert!(controller.is_aborted());
        assert_eq!(controller.reason().as_deref(), Some("interrupt"));
    }

    /// CC `wrappedCanUseTool` (`QueryEngine.ts:243-271`): each result other
    /// than `allow` is recorded under the tool's SDK name (`sdkCompatToolName`,
    /// Agent → Task), and a subagent's context, cloned from the ask's, records
    /// into the same list. A call the interrupt drops after it started records
    /// the deny CC's `catch` returns (`structuredIO.ts:639-649`); a rejection
    /// and a call never started record nothing.
    #[tokio::test]
    async fn wrapped_can_use_tool_records_every_result_but_allow() {
        use crate::types::permissions::{PermissionDecision, PermissionDecisionReason};
        let inner = crate::tool::CanUseToolCallback::new_async_fallible(
            |_tool, input, _context, _assistant_message, _tool_use_id, _force_decision| {
                Box::pin(async move {
                    match input["outcome"].as_str() {
                        Some("allow") => Ok(PermissionDecision::Allow {
                            updated_input: None,
                            user_modified: None,
                            decision_reason: None,
                            tool_use_id: None,
                            accept_feedback: None,
                            content_blocks: Vec::new(),
                        }),
                        Some("deny") => Ok(PermissionDecision::Deny {
                            message: "denied".to_string(),
                            decision_reason: PermissionDecisionReason::Other {
                                reason: "denied".to_string(),
                            },
                            tool_use_id: None,
                        }),
                        Some("reject") => Err(crate::utils::errors::AbortError::new("aborted")),
                        _ => futures::future::pending().await,
                    }
                })
            },
        );
        let denials = PermissionDenials::default();
        let mut context = crate::tool::ToolUseContext::default();
        context.can_use_tool = wrapped_can_use_tool(inner, denials.clone());
        let child = context.clone();
        let agent = crate::tools::agent_tool::agent_tool_schema();
        let bash = crate::tools::bash_tool::bash_tool_schema();
        let assistant = crate::types::message::AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content: Vec::new(),
            model: None,
            stop_reason: None,
            usage: None,
        };
        let input = |outcome: &str| serde_json::json!({"outcome": outcome});
        let decide = |context: &crate::tool::ToolUseContext,
                      tool: &crate::types::tools::Tool,
                      outcome: &str,
                      id: &str| {
            let context = context.clone();
            let tool = tool.clone();
            let input = input(outcome);
            let assistant = assistant.clone();
            let id = id.to_string();
            async move {
                context
                    .can_use_tool
                    .decide_async(&tool, &input, &context, &assistant, &id, None)
                    .await
                    .map(|decision| {
                        decision.map(|decision| {
                            crate::types::permissions::PermissionResult::from(decision).behavior()
                        })
                    })
            }
        };

        assert_eq!(
            decide(&context, &bash, "allow", "toolu_allow").await,
            Ok(Some("allow"))
        );
        assert_eq!(
            decide(&context, &agent, "deny", "toolu_agent").await,
            Ok(Some("deny"))
        );
        assert_eq!(
            decide(&child, &bash, "deny", "toolu_child").await,
            Ok(Some("deny"))
        );
        assert!(
            decide(&context, &bash, "reject", "toolu_reject")
                .await
                .is_err()
        );
        // Never polled: nothing started, nothing recorded.
        drop(decide(&context, &bash, "pending", "toolu_unstarted"));
        // Started, then dropped by the interrupt.
        {
            let interrupted = decide(&context, &bash, "pending", "toolu_interrupted");
            tokio::pin!(interrupted);
            assert!(futures::poll!(interrupted.as_mut()).is_pending());
        }

        let entry = |tool_name: &str, tool_use_id: &str, outcome: &str| {
            serde_json::json!({
                "tool_name": tool_name,
                "tool_use_id": tool_use_id,
                "tool_input": input(outcome),
            })
        };
        assert_eq!(
            denials.snapshot(),
            [
                entry("Task", "toolu_agent", "deny"),
                entry("Bash", "toolu_child", "deny"),
                entry("Bash", "toolu_interrupted", "pending"),
            ]
        );
    }

    #[test]
    fn stream_message_projects_identity_out_of_model_content() {
        let message = Message::Assistant(crate::types::message::AssistantMessage {
            // The ENVELOPE uuid, which is what CC's `normalizeMessage` yields as
            // `uuid: _.uuid` (`utils/queryHelpers.ts:115`) and what the
            // `projected["uuid"]` assertion below checks. The named value used
            // to sit on the identity block with a random envelope, so the
            // assertion pinned the identity uuid instead.
            uuid: "assistant-uuid".to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                AssistantContent::Text("hello".to_string().into()),
                AssistantContent::MessageIdentity(
                    crate::types::message::AssistantMessageIdentity {
                        request_id: Some("req_1".to_string()),
                        api_message_id: Some("msg_1".to_string()),
                        ..Default::default()
                    },
                ),
            ],
            model: Some("claude-test".to_string()),
            stop_reason: Some(crate::types::message::StopReason::EndTurn),
            usage: None,
        });
        let projected = crate::utils::query_helpers::normalize_message(&message).remove(0);
        assert_eq!(projected["type"], "assistant");
        assert_eq!(projected["uuid"], "assistant-uuid");
        assert_eq!(projected["message"]["id"], "msg_1");
        assert_eq!(projected["message"]["content"].as_array().unwrap().len(), 1);
        // `context_management: … ?? null` (`messages.ts:766-770`).
        assert_eq!(
            projected["message"]["context_management"],
            serde_json::Value::Null
        );
        assert!(projected["message"].get("context_management").is_some());
        assert!(projected.get("error").is_none());
    }

    /// CC `normalizeMessage` (`queryHelpers.ts:110-117`) yields `error:
    /// _.error` on every assistant; the API error's category reaches SDK
    /// consumers there.
    #[test]
    fn stream_message_carries_the_api_error_category_like_official() {
        let message =
            Message::Assistant(crate::utils::messages::create_assistant_api_error_message(
                "API Error: 500 boom".to_string(),
                None,
                Some(serde_json::json!("unknown")),
                None,
            ));
        let projected = crate::utils::query_helpers::normalize_message(&message).remove(0);
        assert_eq!(projected["error"], "unknown");
        // `createAssistantMessage`'s message (`messages.ts:386-401`), keys in
        // its order.
        assert_eq!(
            projected["message"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "id",
                "container",
                "model",
                "role",
                "stop_reason",
                "stop_sequence",
                "type",
                "usage",
                "content",
                "context_management"
            ]
        );
        assert_eq!(projected["message"]["model"], "<synthetic>");
        assert_eq!(projected["message"]["stop_reason"], "stop_sequence");
        assert_eq!(projected["message"]["stop_sequence"], "");
        assert_eq!(
            projected["message"]["usage"]["server_tool_use"],
            serde_json::json!({"web_search_requests": 0, "web_fetch_requests": 0})
        );
    }

    /// CC `QueryEngine.ts:739-748` (oracle, Node and Bun): the ack echoes
    /// the message as it was made — the SDK message's own for the submitted
    /// one, a string content for a lone text block otherwise — keys in CC's
    /// order.
    #[test]
    fn a_replay_ack_echoes_the_message_as_made_like_official() {
        let user = crate::utils::messages::create_user_message("please SCEN_TEXT".to_string());
        let ack = replay_ack_value(&user, None);
        assert_eq!(
            ack.as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "type",
                "message",
                "session_id",
                "parent_tool_use_id",
                "uuid",
                "timestamp",
                "isReplay"
            ]
        );
        assert_eq!(
            ack["message"],
            serde_json::json!({"role": "user", "content": "please SCEN_TEXT"})
        );
        assert_eq!(ack["uuid"], serde_json::json!(user.uuid));

        // The prompt as sent keeps the SDK content, under a fresh
        // `{role, content}` (`messages.ts:504-507`).
        let sent = serde_json::json!([{"type": "text", "text": "please SCEN_TEXT"}]);
        assert_eq!(
            replay_ack_value(&user, Some(&sent))["message"],
            serde_json::json!({"role": "user", "content": sent})
        );

        // Several blocks read back as blocks.
        let mut blocks = user.clone();
        blocks
            .content
            .push(crate::types::message::UserContent::Text(
                "more".to_string().into(),
            ));
        assert_eq!(
            replay_ack_value(&blocks, None)["message"]["content"],
            serde_json::json!([
                {"type": "text", "text": "please SCEN_TEXT"},
                {"type": "text", "text": "more"}
            ])
        );

        // A lone text block with other keys came from block content, and is
        // echoed as it is held.
        let block = serde_json::json!(
            {"type": "text", "text": "cached", "cache_control": {"type": "ephemeral"}}
        );
        let mut keyed = user.clone();
        keyed.content = vec![crate::types::message::UserContent::Text(
            crate::types::message::TextBlockParam::with_block_keys(
                "cached".to_string(),
                block.as_object().unwrap(),
            ),
        )];
        assert_eq!(
            replay_ack_value(&keyed, None)["message"]["content"],
            serde_json::json!([block])
        );
    }

    /// Maps to: CC `normalizeMessage`'s user branch (`queryHelpers.ts:203-218`)
    /// — the outbound user event carries uuid/timestamp, `isSynthetic`, and
    /// the raw `tool_use_result` (wrapped with mcpMeta when present); a
    /// message with no tool output omits the key, as jsonStringify drops
    /// undefined.
    #[test]
    fn stream_user_message_carries_tool_use_result_like_official() {
        let raw = serde_json::json!({"stdout": "ok", "stderr": ""});
        let user = |mcp_meta: Option<serde_json::Value>| {
            Message::User(crate::types::message::UserMessage {
                uuid: "user-uuid".to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::UserContent::ToolResult(
                    crate::types::message::ToolResult {
                        tool_use_id: crate::types::ids::ToolUseId("toolu-1".to_string()),
                        content: "ok".to_string(),
                        is_error: false,
                        content_blocks: Vec::new(),
                        tool_use_result: Some(raw.clone()),
                    },
                )],
                is_compact_summary: false,
                plan_content: None,
                image_paste_ids: None,
                is_visible_in_transcript_only: false,
                mcp_meta,
                source_tool_assistant_uuid: None,
                permission_mode: None,
                origin: None,
                summarize_metadata: None,
            })
        };

        let projected = crate::utils::query_helpers::normalize_message(&user(None)).remove(0);
        assert_eq!(projected["uuid"], "user-uuid");
        // `isMeta || isVisibleInTranscriptOnly` is undefined: the key drops.
        assert!(projected.get("isSynthetic").is_none());
        assert!(projected["timestamp"].is_string());
        assert_eq!(projected["tool_use_result"], raw);

        // mcpMeta wraps the raw as `{ content, ...mcpMeta }`.
        let wrapped = crate::utils::query_helpers::normalize_message(&user(Some(
            serde_json::json!({"serverName": "linear"}),
        )))
        .remove(0);
        assert_eq!(wrapped["tool_use_result"]["content"], raw);
        assert_eq!(wrapped["tool_use_result"]["serverName"], "linear");

        // A plain user message has no tool output: the key is absent.
        let plain = Message::User(crate::types::message::UserMessage {
            uuid: "user-plain".to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![crate::types::message::UserContent::Text(
                "hi".to_string().into(),
            )],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let projected = crate::utils::query_helpers::normalize_message(&plain).remove(0);
        assert!(projected.get("tool_use_result").is_none());
    }

    /// Runs one non-querying input through a fresh engine and returns what it
    /// emitted and the history it kept.
    async fn submit_local_input(input: &str) -> (Vec<serde_json::Value>, Vec<Message>) {
        let emitted = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_emitted = emitted.clone();
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                sink_emitted.lock().unwrap().push(message);
            })),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.session_start_completed = true;
        let result = engine.submit_message(input.to_string(), None).await;
        assert_eq!(result, Ok(()), "{input}");
        let emitted = emitted.lock().unwrap().clone();
        (emitted, engine.get_messages().to_vec())
    }

    /// CC `QueryEngine.ts:556-639` for a `local` text command (oracle: `-p
    /// /cost` under Node and Bun): init, the output as an assistant message
    /// carrying the `local_command` row's uuid, then the result — its text
    /// the command's, `num_turns` the history's length less one. The rows
    /// (caveat, command, output) join the history.
    #[tokio::test]
    async fn a_local_text_command_answers_with_its_output_like_official() {
        // The init message loads plugins on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        // Logged out: `/cost` answers with `formatTotalCost()`, all dimmed
        // (a subscriber gets a plain sentence).
        let (_logged_out, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let _settings = IsolatedProjectSettings::pin();
        // Colored output, so the assistant's copy shows the ANSI stripped
        // while the result keeps the command's raw value
        // (`processSlashCommand.tsx:933`).
        let previous_level = chalk::stdout_level();
        chalk::set_stdout_level(3);

        let (emitted, history) = submit_local_input("/cost").await;
        chalk::set_stdout_level(previous_level);

        assert_eq!(history.len(), 3);
        let Message::System(crate::types::message::SystemMessage::LocalCommand { base, content }) =
            &history[2]
        else {
            panic!(
                "expected the local_command output row, got {:?}",
                history[2]
            );
        };
        let output = content
            .strip_prefix("<local-command-stdout>")
            .and_then(|rest| rest.strip_suffix("</local-command-stdout>"))
            .expect("stdout-wrapped output");
        let kinds = emitted
            .iter()
            .map(|value| {
                value["subtype"]
                    .as_str()
                    .unwrap_or(value["type"].as_str().unwrap_or_default())
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(kinds, ["init", "assistant", "success"]);
        assert_eq!(emitted[1]["uuid"], serde_json::json!(base.uuid));
        assert!(output.contains('\u{1b}'), "{output:?}");
        assert_eq!(
            emitted[1]["message"]["content"][0]["text"],
            serde_json::json!(crate::utils::strip_ansi::strip_ansi(output).trim())
        );
        assert_eq!(emitted[2]["result"], serde_json::json!(output));
        assert_eq!(emitted[2]["num_turns"], 2);
    }

    #[tokio::test]
    async fn headless_non_query_turn_clears_stale_command_permission_bucket() {
        let mut initial = crate::state::app_state_store::AppState::default();
        let mut permission = crate::tool::ToolPermissionContext::default();
        permission.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Command,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Read", None,
            )],
        );
        initial.set_tool_permission_context(permission);
        let store = crate::state::store::AppStore::new(initial, None);
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.app_store = Some(store.clone());
        engine.session_start_completed = true;

        let result = engine.submit_message("/help".to_string(), None).await;

        assert_eq!(result, Ok(()), "a local command ends in a success result");
        assert_eq!(
            store.get().tool_permission_context.always_allow_rules
                [&crate::types::permissions::PermissionRuleSource::Command],
            Vec::new()
        );
    }

    /// Maps to: CC `print.ts:3154-3175` / `:3236-3275` — an MCP control
    /// handler writes into the app state, and an ask reads its tool pool, its
    /// `mcpClients` and its command table from one `appState` read
    /// (`print.ts:1988`, `:2004`, `:2148-2151`, `:2158`); `mcp_status` reads
    /// `getAppState().mcp` too (`:1612-1614`).
    ///
    /// The store here holds a server the engine's own set does not — what an
    /// `McpAuthTool` authentication leaves (`McpAuthTool.ts:137-160` writes
    /// the app state only). Every one of those readers sees it.
    #[tokio::test]
    async fn an_ask_and_mcp_status_read_the_mcp_set_the_store_holds() {
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.mcp = Arc::new(crate::state::app_state_store::McpState {
            clients: vec![
                crate::services::mcp::types::McpServerConnection::connected_for_test(
                    "docs",
                    crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs"),
                ),
            ],
            tools: vec![crate::services::mcp::client::mcp_tool_for_test(
                "docs",
                serde_json::json!({
                    "name": "search",
                    "description": "Search the docs",
                    "inputSchema": {"type": "object"}
                }),
            )],
            commands: vec![crate::services::mcp::client::mcp_command_for_test(
                "docs",
                "summarize",
                Some("Summarize docs"),
                &[],
            )],
            ..Default::default()
        });
        let store = crate::state::store::AppStore::new(initial, None);
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.app_store = Some(store.clone());
        engine.session_start_completed = true;

        assert_eq!(engine.mcp_state().tools.len(), 1, "mcp_status's source");

        let result = engine.submit_message("/help".to_string(), None).await;
        assert_eq!(result, Ok(()));
        let context = engine
            .ask_context
            .as_ref()
            .expect("the ask built its context");
        assert!(
            context
                .tools
                .iter()
                .any(|tool| tool.name == "mcp__docs__search"),
            "the ask's tool pool"
        );
        assert!(
            context
                .commands
                .iter()
                .any(|command| command.name.as_ref() == "mcp__docs__summarize"),
            "the ask's command table"
        );
        assert_eq!(
            context
                .mcp_clients
                .iter()
                .map(|server| server.name().to_owned())
                .collect::<Vec<_>>(),
            ["docs"]
        );
    }

    /// CC `QueryEngine.ts:239` `setCwd(cwd)` with `print.ts:2155`'s
    /// `cwd: cwd()`: every ask starts from the process cwd, so a Bash `cd`
    /// left by the previous ask's tool loop is gone.
    #[tokio::test]
    async fn submit_message_matches_official_set_cwd_from_process_cwd() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // A directory of its own for the process cwd the ask starts from,
        // not this repository; the project pin below still wins.
        let process_dir = crate::utils::test_env::TempProjectDir::with_files(&[]);
        let _settings = IsolatedProjectSettings::pin();
        let _process_cwd = crate::utils::test_env::ProcessCwd::set(process_dir.path());
        let left_by_previous_ask = std::env::temp_dir().join("cometix-headless-previous-cd");
        crate::bootstrap::state::set_cwd_state(&left_by_previous_ask);
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.app_store = Some(store);
        engine.session_start_completed = true;

        let result = engine.submit_message("/help".to_string(), None).await;

        assert_eq!(
            (result, crate::bootstrap::state::get_cwd_state()),
            (
                Ok(()),
                std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap()
            )
        );
    }

    /// CC print builds the tool-use context afresh on every ask from the
    /// current app state (QueryEngine.ts:335-395), as a new engine per ask
    /// does (`:1249`): its `getAppState` is the engine's, unwrapped, and it
    /// holds this ask's command table.
    #[tokio::test]
    async fn each_ask_builds_its_context_from_this_asks_app_state_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let mut state = crate::state::app_state_store::AppState::default();
        state.effort_value = Some(crate::utils::effort::EffortValue::Named("high".into()));
        state.fast_mode = true;
        let store = crate::state::store::AppStore::new(state, None);
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.app_store = Some(store);
        engine.session_start_completed = true;

        let result = engine.submit_message("/help".to_string(), None).await;

        assert_eq!(result, Ok(()));
        let context = engine
            .ask_context
            .as_ref()
            .expect("the ask built its context");
        let read = context.get_app_state();
        assert_eq!(
            (read.effort_value.clone(), read.fast_mode),
            (
                Some(crate::utils::effort::EffortValue::Named("high".into())),
                true
            )
        );
        assert!(!context.commands.is_empty());
        assert_eq!(
            context.app_store.get_state_override,
            crate::tool::GetAppStateCallback::default()
        );
        // `QueryEngine.ts:376-384`, `:524`: the engine's `updateFileHistoryState`.
        assert!(context.update_file_history_state.0.is_some());
    }

    /// CC `QueryEngine.ts:191`, `:198`, `:369-373`, with a new engine per ask
    /// (`:1249`): every ask runs on the engine's one read cache, and on
    /// nested memory paths and trigger Sets of its own.
    #[tokio::test]
    async fn each_ask_shares_the_read_cache_and_starts_its_own_sets_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.session_start_completed = true;

        assert_eq!(
            engine.submit_message("/help".to_string(), None).await,
            Ok(())
        );
        let first = engine.ask_context.clone().expect("the first ask's context");
        first
            .loaded_nested_memory_paths
            .add("/project/CLAUDE.md".to_string());
        assert_eq!(
            engine.submit_message("/help".to_string(), None).await,
            Ok(())
        );
        let second = engine
            .ask_context
            .clone()
            .expect("the second ask's context");

        assert!(
            second
                .read_file_state
                .same_identity(&engine.read_file_state)
        );
        assert!(second.read_file_state.same_identity(&first.read_file_state));
        assert!(
            !second
                .loaded_nested_memory_paths
                .same_identity(&first.loaded_nested_memory_paths)
        );
        assert!(second.loaded_nested_memory_paths.is_empty());
    }

    /// CC print's `get_context_usage` (`print.ts:2961-2975`) builds its options
    /// at request time from the app state, so it answers before any ask.
    #[tokio::test]
    async fn context_usage_is_built_at_request_time_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.push_history(Message::User(crate::utils::messages::create_user_message(
            "earlier".into(),
        )));

        let first = engine
            .context_usage_context()
            .await
            .expect("no ask has run, and the options still build");
        assert_eq!(first.messages, engine.get_messages());
        assert!(!first.messages.is_empty());

        // What the store holds when the request comes.
        engine.set_app_state(|state| {
            state.effort_value = Some(crate::utils::effort::EffortValue::Named("low".into()));
        });
        let second = engine.context_usage_context().await.unwrap();
        assert_eq!(
            second.get_app_state().effort_value,
            Some(crate::utils::effort::EffortValue::Named("low".into()))
        );
    }

    fn read_state_entry(
        path: &str,
        timestamp_ms: i64,
    ) -> crate::utils::query_helpers::ReadFileStateEntry {
        crate::utils::query_helpers::ReadFileStateEntry {
            path: path.to_string(),
            content: Some(format!("seen at {timestamp_ms}")),
            timestamp_ms: Some(timestamp_ms),
            offset: None,
            limit: None,
            is_partial_view: false,
            source: crate::utils::query_helpers::ReadFileStateSource::Read,
        }
    }

    /// CC `ask`'s finally hands the engine's cache to print's
    /// `setReadFileCache` (`QueryEngine.ts:1290-1294`, `print.ts:2172-2180`),
    /// which applies each pending seed over a missing or older entry and
    /// clears them, also when the ask threw before reaching the model.
    ///
    /// The throw: an `--add-dir` with a NUL byte fails the permission setup
    /// (`expandPath`, `utils/path.ts`), which the engine runs on its first ask.
    #[tokio::test]
    async fn a_failed_submit_still_applies_the_pending_seeds_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig {
                add_dirs: vec![std::path::PathBuf::from("bad\0dir")],
                ..CliConfig::default()
            },
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine
            .read_file_state
            .set_entry(read_state_entry("/seeded/newer-in-cache", 200));
        engine.seed_read_state(read_state_entry("/seeded/newer-in-cache", 100));
        engine.seed_read_state(read_state_entry("/seeded/missing", 100));

        let result = engine.submit_message("hello".to_string(), None).await;

        assert!(result.is_err(), "the permission setup fails the submit");
        let cache = &engine.read_file_state;
        let timestamp = |path: &str| {
            cache
                .get(std::path::Path::new(path))
                .and_then(|entry| entry.timestamp_ms)
        };
        assert_eq!(
            (
                timestamp("/seeded/newer-in-cache"),
                timestamp("/seeded/missing")
            ),
            (Some(200), Some(100))
        );
        assert!(engine.overrides.read_state_seeds.is_empty());

        // The cache exists before any ask (print's `readFileState`,
        // `print.ts:1151`), so a first submit that fails early applies the
        // seeds too.
        let mut first = QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig {
                add_dirs: vec![std::path::PathBuf::from("bad\0dir")],
                ..CliConfig::default()
            },
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        first.seed_read_state(read_state_entry("/seeded/missing", 100));
        assert!(
            first
                .submit_message("hello".to_string(), None)
                .await
                .is_err()
        );
        assert_eq!(
            first.get_read_file_state(),
            vec![read_state_entry("/seeded/missing", 100)]
        );
        assert!(first.overrides.read_state_seeds.is_empty());
    }

    /// CC's local `messages` (`QueryEngine.ts:434`) never receives the
    /// system messages the loop appends to `mutableMessages` (`:897-916`),
    /// except compact boundaries; what was copied before the loop keeps them.
    #[test]
    fn the_transcript_view_leaves_out_this_turns_system_messages_like_official() {
        use crate::types::message::{SystemBase, SystemMessage};
        let system = |text: &str| {
            Message::System(SystemMessage::LocalCommand {
                base: SystemBase::new(),
                content: text.to_string(),
            })
        };
        let boundary = Message::System(SystemMessage::CompactBoundary {
            base: SystemBase::new(),
            compact_metadata: None,
            logical_parent_uuid: None,
        });
        let messages = vec![
            Message::User(crate::utils::messages::create_user_message(
                "earlier".into(),
            )),
            system("copied"),
            Message::User(crate::utils::messages::create_user_message("prompt".into())),
            system("this turn"),
            boundary.clone(),
            Message::Assistant(crate::utils::messages::create_assistant_message(
                "reply".into(),
            )),
        ];

        let view = transcript_view(&messages, 3).collect::<Vec<_>>();

        assert_eq!(
            view,
            [
                &messages[0],
                &messages[1],
                &messages[2],
                &messages[4],
                &messages[5]
            ]
        );
    }

    /// `QueryEngine.ts:695-716`: before a compact boundary is written, what
    /// `mutableMessages` holds up through the preserved segment's tail is
    /// recorded — this turn's system messages included. Then the boundary is
    /// recorded from `messages` (parent: the last recorded message) and both
    /// arrays restart at it (`:918-933`).
    #[test]
    fn a_compact_boundary_records_the_preserved_tail_then_restarts_like_official() {
        use crate::types::message::{CompactMetadata, SystemBase, SystemMessage};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-qe-boundary-{}", uuid::Uuid::new_v4()));
        let original = root.join("project");
        std::fs::create_dir_all(&original).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let _project = crate::utils::test_env::PinnedProjectDir::at(&original);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _skip_history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        crate::bootstrap::state::set_session_persistence_disabled(false);
        let id = uuid::Uuid::new_v4().to_string();
        let previous = (
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
        );
        crate::bootstrap::state::switch_session(id.clone(), None);
        crate::utils::session_storage::reset_session_file_pointer();

        let user =
            |text: &str| Message::User(crate::utils::messages::create_user_message(text.into()));
        let assistant = |text: &str| {
            Message::Assistant(crate::utils::messages::create_assistant_message(
                text.into(),
            ))
        };
        let retry = Message::System(crate::utils::messages::create_system_api_error_message(
            "overloaded".into(),
            0,
            1,
            10,
        ));
        let mut messages = vec![user("u1"), assistant("a1"), user("u2")];
        record_transcript(messages.iter()).unwrap();
        let mut turn_start = messages.len();
        push_query_message(&mut messages, &mut turn_start, retry).unwrap();
        push_query_message(&mut messages, &mut turn_start, assistant("a2")).unwrap();
        let tail = messages.last().unwrap().uuid().to_string();
        let boundary = Message::System(SystemMessage::CompactBoundary {
            base: SystemBase::new(),
            compact_metadata: Some(CompactMetadata {
                preserved_segment: Some(serde_json::json!({
                    "headUuid": messages[2].uuid(),
                    "anchorUuid": messages[2].uuid(),
                    "tailUuid": tail,
                })),
                trigger: Some("auto".into()),
                ..CompactMetadata::default()
            }),
            logical_parent_uuid: None,
        });
        let boundary_uuid = boundary.uuid().to_string();
        push_query_message(&mut messages, &mut turn_start, boundary).unwrap();
        push_query_message(&mut messages, &mut turn_start, user("summary")).unwrap();
        futures::executor::block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        let path = crate::utils::session_storage::get_session_file_path(
            &original.display().to_string(),
            &id,
        );
        let rows = crate::utils::json::parse_jsonl(&std::fs::read(&path).unwrap())
            .into_iter()
            .filter(|row| row.get("uuid").is_some())
            .collect::<Vec<_>>();
        crate::bootstrap::state::switch_session(previous.0, previous.1);
        let _ = std::fs::remove_dir_all(&root);

        let label = |row: &serde_json::Value| {
            let content = &row["message"]["content"];
            let text = content
                .as_str()
                .or_else(|| content[0]["text"].as_str())
                .unwrap_or_default();
            row["subtype"]
                .as_str()
                .map_or_else(|| text.to_string(), str::to_string)
        };
        let uuid_of = |wanted: &str| {
            rows.iter()
                .find(|row| label(row) == wanted)
                .map(|row| row["uuid"].clone())
                .unwrap()
        };
        let parent_of = |wanted: &str| {
            rows.iter()
                .find(|row| label(row) == wanted)
                .map(|row| row["parentUuid"].clone())
                .unwrap()
        };
        assert_eq!(
            rows.iter().map(label).collect::<Vec<_>>(),
            [
                "u1",
                "a1",
                "u2",
                "a2",
                "api_error",
                "compact_boundary",
                "summary"
            ]
        );
        // The tail record found u2 as the last recorded message before the
        // retry row; the boundary hangs off the last one `messages` holds.
        assert_eq!(parent_of("api_error"), uuid_of("u2"));
        assert_eq!(parent_of("compact_boundary"), serde_json::Value::Null);
        assert_eq!(
            rows.iter()
                .find(|row| label(row) == "compact_boundary")
                .map(|row| row["logicalParentUuid"].clone()),
            Some(uuid_of("a2"))
        );
        assert_eq!(parent_of("summary"), serde_json::json!(boundary_uuid));
        assert_eq!(
            (
                messages.iter().map(Message::uuid).collect::<Vec<_>>(),
                turn_start
            ),
            (
                vec![
                    boundary_uuid.as_str(),
                    rows.last().unwrap()["uuid"].as_str().unwrap()
                ],
                0
            )
        );
    }

    /// CC main.tsx:2596-2634 initializes once; QueryEngine.ts:273 uses getAppState.
    /// A now-invalid CLI path must not re-enter validation on the next submit.
    #[tokio::test]
    async fn continued_query_matches_official_startup_directory_lifetime() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let mut initial = crate::state::app_state_store::AppState::default();
        let permission = crate::utils::permissions::permission_update::apply_permission_update(
            &crate::tool::ToolPermissionContext::default(),
            &crate::types::permissions::PermissionUpdate::AddDirectories {
                destination: crate::types::permissions::PermissionUpdateDestination::Session,
                directories: vec!["/z-session-directory".into(), "/a-session-directory".into()],
            },
        );
        initial.set_tool_permission_context(permission.clone());
        let store = crate::state::store::AppStore::new(initial, None);
        let mut config = CliConfig::default();
        config
            .add_dirs
            .push(std::path::PathBuf::from("invalid\0directory"));
        let mut engine = QueryEngine::new(QueryEngineConfig {
            cli_config: config,
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        });
        engine.app_store = Some(store.clone());
        engine.session_start_completed = true;
        for _ in 0..2 {
            let result = engine.submit_message("/help".to_string(), None).await;
            assert_eq!(result, Ok(()));
            assert_eq!(
                engine
                    .app_store
                    .as_ref()
                    .unwrap()
                    .get()
                    .tool_permission_context
                    .additional_working_directories,
                permission.additional_working_directories
            );
        }
        assert_eq!(
            store
                .get()
                .tool_permission_context
                .additional_working_directories,
            permission.additional_working_directories
        );
    }

    /// CC `getModelUsage()` (`bootstrap/state.ts:826-828`) as a result's
    /// `modelUsage`: each model's stored window and output cap, the cost as a
    /// JS number, the models in the order they were first used.
    #[test]
    fn model_usage_reads_the_stored_usage_like_official() {
        crate::cost_tracker::reset_cost_state();
        let usage = |cost_usd| crate::entrypoints::sdk::core_schemas::ModelUsage {
            input_tokens: 1,
            cost_usd,
            context_window: 123,
            max_output_tokens: 456,
            ..Default::default()
        };
        crate::bootstrap::state::add_to_total_cost_state(0.0, usage(0.0), "model-b");
        crate::bootstrap::state::add_to_total_cost_state(1.5, usage(1.5), "model-a");

        let value = model_usage_value();

        let models = value.as_object().unwrap();
        assert_eq!(models.keys().collect::<Vec<_>>(), ["model-b", "model-a"]);
        assert_eq!(
            (
                &models["model-b"]["contextWindow"],
                &models["model-b"]["maxOutputTokens"]
            ),
            (&serde_json::json!(123), &serde_json::json!(456))
        );
        assert_eq!(models["model-b"]["costUSD"].to_string(), "0");
        assert_eq!(models["model-a"]["costUSD"].to_string(), "1.5");
        crate::cost_tracker::reset_cost_state();
    }

    /// CC `QueryEngine.ts:274-276`: a model alias is resolved, both the one
    /// `setModel` set and the launch model the override holds. The saved
    /// `opus[1m]` used to reach the API as the literal `opus`.
    #[test]
    fn initial_main_loop_model_resolves_aliases_like_query_engine() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _model = EnvVarGuard::unset("ANTHROPIC_MODEL");
        let _opus = EnvVarGuard::set("ANTHROPIC_DEFAULT_OPUS_MODEL", "custom-opus");
        let _sonnet = EnvVarGuard::set("ANTHROPIC_DEFAULT_SONNET_MODEL", "custom-sonnet");
        let original = crate::bootstrap::state::get_main_loop_model_override();

        crate::bootstrap::state::set_main_loop_model_override(Some(Some("opus[1m]".into())));
        let mut overrides = QueryEngineOverrides::default();
        assert_eq!(initial_main_loop_model(&overrides), "custom-opus[1m]");

        overrides.model = Some("sonnet".into());
        assert_eq!(initial_main_loop_model(&overrides), "custom-sonnet");
        // `userSpecifiedModel ? ...`: an empty one is unset.
        overrides.model = Some(String::new());
        assert_eq!(initial_main_loop_model(&overrides), "custom-opus[1m]");

        crate::bootstrap::state::set_main_loop_model_override(original);
    }

    /// CC tests `jsonSchema` for truthiness at both call sites: the tool is
    /// the argv schema's when truthy (`main.tsx:2779`), else the init one's
    /// (`print.ts:1493`), appended after the sorted pool; the engine's schema
    /// is `getInitJsonSchema() ?? options.jsonSchema` (`print.ts:2166`), and
    /// `structured_required` its truthiness (`QueryEngine.ts:331`).
    #[test]
    fn json_schema_slots_follow_cc_truthiness() {
        let engine = |argv: Option<serde_json::Value>, init: Option<serde_json::Value>| {
            let mut engine = QueryEngine::new(QueryEngineConfig {
                cli_config: CliConfig::default(),
                schema: argv,
                resume_seed: None,
                mcp_state: Some(crate::state::app_state_store::McpState::default()),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: headless_commands_for_tests(),
                launch_permission: None,
            });
            if let Some(init) = init {
                engine.set_init_schema(init);
            }
            engine
        };
        let object = serde_json::json!({"type": "object"});
        let init = serde_json::json!({"type": "object", "required": ["a"]});
        let required = |engine: &QueryEngine| {
            engine
                .schema()
                .is_some_and(crate::utils::zod::js_to_boolean)
        };
        for falsy in [
            serde_json::json!(false),
            serde_json::Value::Null,
            serde_json::json!(0),
        ] {
            let argv_only = engine(Some(falsy.clone()), None);
            assert_eq!(argv_only.tool_schema(), (None, false), "{falsy}");
            assert!(!required(&argv_only), "{falsy}");

            let with_init = engine(Some(falsy.clone()), Some(init.clone()));
            assert_eq!(with_init.tool_schema(), (Some(&init), true), "{falsy}");
            assert!(required(&with_init), "{falsy}");
        }
        let both = engine(Some(object.clone()), Some(init.clone()));
        assert_eq!(both.tool_schema(), (Some(&object), false));
        assert_eq!(both.schema(), Some(&init));
    }

    /// Rust-only carrier: while it holds, the latest settings change is
    /// kept for the store `ensure_app_store` makes; dropped, it no longer
    /// listens.
    #[test]
    fn held_settings_change_keeps_the_latest_change_until_dropped() {
        use crate::utils::settings::change_detector::notify_change;
        use crate::utils::settings::constants::SettingSource;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = HeldSettingsChange::hold();
        let latest = Arc::clone(&held.latest);
        assert_eq!(*latest.lock().unwrap(), None);
        notify_change(SettingSource::Project);
        notify_change(SettingSource::Flag);
        assert_eq!(*latest.lock().unwrap(), Some(SettingSource::Flag));
        drop(held);
        notify_change(SettingSource::User);
        assert_eq!(*latest.lock().unwrap(), Some(SettingSource::Flag));
    }

    /// CC `print.ts:517-532`: a settings change in a headless session is
    /// applied to the store, and `fastMode` follows the settings —
    /// `fastMode: true` without `fastModePerSessionOptIn` — while fast mode
    /// is available; with `CLAUDE_CODE_DISABLE_FAST_MODE=1` it is left alone.
    #[test]
    fn a_headless_settings_change_syncs_fast_mode_like_official() {
        use crate::utils::settings::constants::SettingSource;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let config = std::env::temp_dir().join(format!("hl1-fast-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&config).unwrap();
        let _config = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let fast_after = |settings: &str, disabled: bool| {
            let _disable = if disabled {
                crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_DISABLE_FAST_MODE", "1")
            } else {
                crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_DISABLE_FAST_MODE")
            };
            std::fs::write(config.join("settings.json"), settings).unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            );
            apply_headless_settings_change(SettingSource::User, &store);
            let state = store.get();
            (state.settings.fast_mode, state.fast_mode)
        };

        assert_eq!(
            fast_after(r#"{"fastMode": true}"#, false),
            (Some(true), true)
        );
        assert_eq!(
            fast_after(
                r#"{"fastMode": true, "fastModePerSessionOptIn": true}"#,
                false
            ),
            (Some(true), false)
        );
        assert_eq!(
            fast_after(r#"{"fastMode": true}"#, true),
            (Some(true), false)
        );
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(&config);
    }
}

#[cfg(test)]
mod sdk_mapper_tests {
    use super::*;
    use crate::utils::test_env::PinnedProjectDir;

    #[test]
    fn system_stream_output_matches_official_compact_and_local_command_mappers() {
        let boundary = Message::System(crate::types::message::SystemMessage::compact_boundary(
            Some(crate::types::message::CompactMetadata {
                trigger: Some("manual".to_string()),
                pre_tokens: Some(11),
                preserved_segment: Some(
                    serde_json::json!({"headUuid":"h","anchorUuid":"a","tailUuid":"t"}),
                ),
                ..Default::default()
            }),
        ));
        let sdk = system_message_value(&boundary).unwrap();
        assert_eq!(sdk["type"], "system");
        assert_eq!(sdk["subtype"], "compact_boundary");
        assert_eq!(sdk["uuid"], boundary.uuid());
        assert_eq!(sdk["compact_metadata"]["pre_tokens"], 11);
        assert_eq!(
            sdk["compact_metadata"]["preserved_segment"]["anchor_uuid"],
            "a"
        );
        let command = crate::utils::conversation::into_typed_messages(vec![serde_json::json!({
            "type":"system","subtype":"local_command","uuid":"local-output",
            "content":"<local-command-stdout>\u{1b}[2mcost\u{1b}[0m</local-command-stdout>",
        })])
        .pop()
        .unwrap();
        let sdk = system_message_value(&command).unwrap();
        assert_eq!(sdk["type"], "assistant");
        assert_eq!(sdk["uuid"], "local-output");
        assert_eq!(sdk["message"]["content"][0]["text"], "cost");
        let input = crate::utils::conversation::into_typed_messages(vec![serde_json::json!({
            "type":"system","subtype":"local_command","uuid":"local-input",
            "content":"<command-name>/cost</command-name>",
        })])
        .pop()
        .unwrap();
        assert!(system_message_value(&input).is_none());
    }
    #[test]
    fn first_local_query_without_sdk_initialize_keeps_process_executor_live() {
        const CHILD: &str = "COMETIX_FIRST_QUERY_PLUGIN_CHILD";
        if let Some(root) = crate::utils::process_env::var_os(CHILD) {
            assert!(crate::utils::process_runtime::process_runtime_handle().is_none());
            let root = std::path::PathBuf::from(root);
            crate::utils::process_env::set("CLAUDE_CONFIG_DIR", root.join("config"));
            // Exercise the full tool registry, including Agent's eager schema.
            crate::utils::process_env::set("CLAUDE_CODE_SIMPLE", "0");
            let _project = PinnedProjectDir::at(&root);
            crate::bootstrap::state::set_inline_plugins(vec![root.join("plugin")]);
            crate::commands::clear_commands_cache();
            crate::utils::plugins::plugin_loader::clear_plugin_cache(None);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            crate::utils::process_runtime::set_process_runtime_handle(runtime.handle().clone());
            // With a sink, as print always has, the init message's skills and
            // plugins load on this topology too (`QueryEngine.ts:534-537`):
            // the engine awaits the cold plugin load while `spawn_blocking`'s
            // command load waits on the same one.
            let emitted = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink_emitted = emitted.clone();
            let mut engine = QueryEngine::new(QueryEngineConfig {
                cli_config: CliConfig {
                    print: true,
                    tools: Some(vec!["Read".into()]),
                    ..Default::default()
                },
                schema: None,
                resume_seed: None,
                mcp_state: None,
                output_sink: Some(QueryEngine::output_sink(move |message| {
                    sink_emitted.lock().unwrap().push(message);
                })),
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: headless_commands_for_tests(),
                launch_permission: None,
            });
            // A first query that stalls its event loop hangs this child, and
            // the parent test with it, until the harness timeout.
            let result = runtime.block_on(engine.submit_message("/cost".to_string(), None));
            // A non-querying local command ends in a success result
            // (`QueryEngine.ts:556-639`); this fixture never reaches a model
            // call, and does not alter that.
            assert_eq!(result, Ok(()));
            let state = engine.app_store.as_ref().unwrap().get();
            assert!(
                state
                    .agent_definitions
                    .active_agents
                    .iter()
                    .any(|agent| agent.agent_type == "first-query:reviewer")
            );
            let emitted = emitted.lock().unwrap();
            let init = emitted
                .iter()
                .find(|message| message["subtype"] == "init")
                .expect("the ask yields its init message");
            assert_eq!(init["plugins"][0]["name"], "first-query", "{init}");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("first-query-plugin-{}", uuid::Uuid::new_v4()));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        for dir in [
            "config",
            "plugin/.claude-plugin",
            "plugin/commands",
            "plugin/agents",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(
            root.join("plugin/.claude-plugin/plugin.json"),
            r#"{"name":"first-query"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("plugin/commands/probe.md"),
            "---\ndescription: Never execute\n---\nFixture",
        )
        .unwrap();
        std::fs::write(
            root.join("plugin/agents/reviewer.md"),
            "---\nname: reviewer\ndescription: Never execute\n---\nFixture",
        )
        .unwrap();
        let child=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","query_engine::sdk_mapper_tests::first_local_query_without_sdk_initialize_keeps_process_executor_live","--nocapture"])
            .env(CHILD,&root).current_dir(&root).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::inherit()).spawn().unwrap();
        // A deadlocked first query never exits and leaves the test to the
        // harness timeout, the child's stderr passing through so what it
        // reached still shows; reading stdout while waiting keeps a chatty
        // child from blocking on a full pipe.
        eprintln!("first local query: waiting for the child test");
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

#[cfg(test)]
mod phase_rs_d_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, ProcessCwd, TEST_ENV_LOCK, TempProjectDir};

    fn engine() -> QueryEngine {
        QueryEngine::new(QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: headless_commands_for_tests(),
            launch_permission: None,
        })
    }

    /// CC `print.ts:1823-1829`: once the skill change detector reports a
    /// skill file change (its reload clears the caches first,
    /// `skillChangeDetector.ts:255-279`), the next ask's command table is a
    /// fresh `getCommands(cwd())`, so a skill added mid-session is in it;
    /// with no change reported the table stays. The detector's own emission
    /// is its module's to test; this bumps the engine's subscription count
    /// as that emission does.
    #[tokio::test]
    async fn a_skill_added_mid_session_is_in_the_next_asks_commands_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let project = TempProjectDir::with_files(&[]);
        let _cwd = ProcessCwd::set(project.path());
        // The command table loads plugin commands on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::skills::load_skills_dir::clear_skill_caches();
        crate::commands::clear_commands_cache();
        let mut engine = engine();
        let has_skill = |engine: &QueryEngine| {
            engine
                .overrides
                .commands
                .iter()
                .any(|command| command.name == "phase-new-skill")
        };
        assert!(!has_skill(&engine));

        let skill = project.path().join(".claude/skills/phase-new-skill");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\ndescription: A skill added mid-session\n---\nDo the thing.\n",
        )
        .unwrap();

        engine.refresh_commands_on_skill_change().await;
        assert!(!has_skill(&engine), "no change reported, no new table");

        crate::skills::load_skills_dir::clear_skill_caches();
        crate::commands::clear_commands_cache();
        engine
            .skill_changes
            .as_ref()
            .expect("a non-bare engine subscribes to skill changes")
            .0
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        engine.refresh_commands_on_skill_change().await;
        assert!(has_skill(&engine), "the next ask's table has the new skill");

        crate::skills::load_skills_dir::clear_skill_caches();
        crate::commands::clear_commands_cache();
    }

    /// CC `main.tsx:3742-3755`: once the headless store exists, the detached
    /// auto mode gate check runs, and with the gate closed (here by the
    /// settings' `permissions.disableAutoMode: "disable"`) a session in auto
    /// mode is put back to default, marked unavailable.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_auto_mode_gate_puts_a_headless_auto_session_back_to_default_like_official() {
        use crate::tool::ToolPermissionContext;
        use crate::types::permissions::PermissionMode;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _classifier = EnvVarGuard::set("COMETIX_TRANSCRIPT_CLASSIFIER", "1");
        let _overrides = EnvVarGuard::unset("CLAUDE_INTERNAL_FC_OVERRIDES");
        crate::services::analytics::growthbook::reset_growth_book();
        crate::utils::config::set_test_global_config(Some(Default::default()));
        crate::utils::permissions::auto_mode_state::reset_for_testing();
        crate::utils::settings::settings_cache::set_session_settings_cache(
            crate::utils::settings::validation::SettingsWithErrors {
                settings: serde_json::from_value(
                    serde_json::json!({"permissions": {"disableAutoMode": "disable"}}),
                )
                .unwrap(),
                errors: vec![],
                policy_settings: None,
            },
        );
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState {
                tool_permission_context: Arc::new(ToolPermissionContext {
                    mode: PermissionMode::Auto,
                    ..Default::default()
                }),
                ..crate::state::app_state_store::AppState::default()
            },
            None,
        );
        let (changed, changes) = async_channel::unbounded::<()>();
        let _listener = store.subscribe(Arc::new(move || {
            let _ = changed.try_send(());
        }));

        start_headless_store_watchers(&store);
        // A check that never writes leaves the test to the harness timeout.
        eprintln!("headless store: waiting for the auto mode gate check");
        while store.get().tool_permission_context.mode != PermissionMode::Default {
            changes.recv().await.expect("the store subscription ended");
        }
        assert_eq!(
            store.get().tool_permission_context.is_auto_mode_available,
            Some(false)
        );

        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::permissions::auto_mode_state::reset_for_testing();
        crate::utils::config::set_test_global_config(None);
        crate::services::analytics::growthbook::reset_growth_book();
    }
}
