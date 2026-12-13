//! Non-interactive `-p` and structured-I/O execution.
//! Maps to CC `cli/print.ts:453-5251`.
//!
//! Owner boundary: CC splits this surface across TWO files. `cli/print.ts`
//! declares the headless entry (`runHeadless` `:455-975`,
//! `runHeadlessStreaming` `:976`), the control-request handlers
//! (`handleInitializeRequest` `:4336`, `handleSetPermissionMode` `:4568`,
//! `handleMcpSetServers` `:5353`, …) and the result framing; `cli/structuredIO.ts`
//! declares the `StructuredIO` class that owns the SDK control protocol.
//! The latter's port lives in [`crate::cli::structured_io`], not here.
//!
//! Stateful model/query ownership lives in `crate::query_engine`, mapping
//! `QueryEngine.ts`; this module only owns CLI startup and wire protocol I/O.

use crate::cli::CliConfig;
use crate::cli::structured_io::{SdkControlBridge, create_hook_callback, request_sdk_elicitation};
use crate::query_engine::{
    QueryEngine, QueryEngineConfig, QueryEngineReplayInput, QueryEngineResumeSeed,
};
#[cfg(test)]
use crate::types::message::AssistantContent;
use crate::types::message::Message;
use std::io::Read;

/// Callback lifetime carrier for CC `cli/print.ts:1129-1142` and
/// `:2677/:4137`: register once for headless streaming, unregister on exit.
/// The quota service retains its own equality deduplication.
struct SdkRateLimitListener(u64);

impl SdkRateLimitListener {
    fn new(emit: crate::query_engine::QueryEngineOutputSink) -> Self {
        Self(crate::services::claude_ai_limits::subscribe(
            move |limits| {
                if let Some(info) =
                    crate::utils::messages::mappers::to_sdk_rate_limit_info(Some(&limits))
                {
                    emit(serde_json::json!({
                        "type": "rate_limit_event",
                        "rate_limit_info": info,
                        "uuid": uuid::Uuid::new_v4().to_string(),
                        "session_id": crate::bootstrap::state::get_session_id(),
                    }));
                }
            },
        ))
    }
}

impl Drop for SdkRateLimitListener {
    fn drop(&mut self) {
        crate::services::claude_ai_limits::unsubscribe(self.0);
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ControlInput {
    request_id: String,
    request: serde_json::Value,
}

/// The parsed `control_response` payload. CC's counterpart is
/// `SDKControlResponse` (`entrypoints/sdk/controlTypes.ts`), imported by BOTH
/// `cli/print.ts` and `cli/structuredIO.ts` — hence `pub(super)`: it stays with
/// the line parser that produces it and is read by
/// [`crate::cli::structured_io`], which awaits it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ControlResponseInput {
    pub(super) request_id: String,
    pub(super) subtype: String,
    pub(super) response: Option<serde_json::Value>,
    pub(super) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct UserInput {
    text: String,
    /// The content when it was sent as blocks (CC's queued `value` is then
    /// the array, `print.ts:4106`); `text` is their text.
    blocks: Option<Vec<serde_json::Value>>,
    uuid: Option<String>,
    timestamp: Option<serde_json::Value>,
    /// The line's `message` as sent, which a duplicate's acknowledgment
    /// echoes (`print.ts:4080`).
    message: serde_json::Value,
    /// The line's `priority` (`coreSchemas.ts:1280`), queued with it
    /// (`print.ts:4108`); absent is the queue's `next`. A value outside the
    /// three is taken as absent: CC would queue it as given, where no
    /// priority lookup finds it.
    priority: crate::utils::message_queue_manager::QueuePriority,
}

impl UserInput {
    /// A prompt with nothing in it: no text, and no block but text ones.
    /// The port does not run one, where CC queues it; the reader does not
    /// count it.
    fn is_empty_prompt(&self) -> bool {
        self.text.is_empty()
            && self.blocks.as_ref().is_none_or(|blocks| {
                blocks.iter().all(|block| {
                    block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                })
            })
    }
}

/// CC `print.ts:393-413`: the user message ids this session has received,
/// the oldest forgotten past 10,000.
#[derive(Default)]
struct ReceivedMessageUuids {
    ids: std::collections::HashSet<String>,
    order: std::collections::VecDeque<String>,
}

impl ReceivedMessageUuids {
    const MAX: usize = 10_000;

    fn has(&self, uuid: &str) -> bool {
        self.ids.contains(uuid)
    }

    /// `trackReceivedMessageUuid`.
    fn track(&mut self, uuid: &str) {
        if !self.ids.insert(uuid.to_string()) {
            return;
        }
        self.order.push_back(uuid.to_string());
        while self.order.len() > Self::MAX {
            if let Some(old) = self.order.pop_front() {
                self.ids.remove(&old);
            }
        }
    }
}

/// A user message [`duplicate_user_message_uuid`] found already received.
#[derive(Debug, PartialEq)]
struct DuplicateUserMessage<'a> {
    uuid: &'a str,
    /// The transcript holds it (`existsInSession`), as opposed to only this
    /// session's received ids.
    exists_in_session: bool,
}

/// CC `print.ts:4063-4097`: a user message whose id the transcript or this
/// session already holds is a duplicate, acknowledged instead of run; a new
/// id is tracked. An empty id is none.
fn duplicate_user_message_uuid<'a>(
    uuid: Option<&'a str>,
    received: &mut ReceivedMessageUuids,
) -> Option<DuplicateUserMessage<'a>> {
    let uuid = uuid.filter(|uuid| !uuid.is_empty())?;
    let session_id = crate::bootstrap::state::get_session_id();
    let exists_in_session =
        crate::utils::session_storage::does_message_exist_in_session(&session_id, uuid);
    if exists_in_session || received.has(uuid) {
        crate::utils::debug::log_for_debugging(&format!("Skipping duplicate user message: {uuid}"));
        return Some(DuplicateUserMessage {
            uuid,
            exists_in_session,
        });
    }
    received.track(uuid);
    None
}

/// CC `print.ts:4076-4084`: a duplicate user message is acknowledged with
/// the `message` it was sent with, keys in CC's order; an absent `message`
/// or `timestamp` drops out like `undefined`.
fn duplicate_user_message_ack(
    message: &serde_json::Value,
    uuid: &str,
    timestamp: Option<&serde_json::Value>,
) -> serde_json::Value {
    let mut ack = serde_json::Map::new();
    ack.insert("type".into(), "user".into());
    if !message.is_null() {
        ack.insert("message".into(), message.clone());
    }
    ack.insert(
        "session_id".into(),
        crate::bootstrap::state::get_session_id().into(),
    );
    ack.insert("parent_tool_use_id".into(), serde_json::Value::Null);
    ack.insert("uuid".into(), uuid.into());
    if let Some(timestamp) = timestamp {
        ack.insert("timestamp".into(), timestamp.clone());
    }
    ack.insert("isReplay".into(), true.into());
    ack.into()
}

/// A line's top-level `uuid`, which the server injects into the events it
/// relays and which closes their command lifecycle (`print.ts:2822-2828`,
/// `structuredIO.ts:363-373`). An empty one is none, as print's truthiness
/// check leaves it; a non-string one is none too, where print's check would
/// pass a truthy one on (`structuredIO.ts:367-370` takes strings only).
fn line_event_id(value: &serde_json::Value) -> Option<String> {
    value
        .get("uuid")
        .and_then(serde_json::Value::as_str)
        .filter(|uuid| !uuid.is_empty())
        .map(str::to_string)
}

#[derive(Clone, Debug, PartialEq)]
enum StructuredInput {
    User(UserInput),
    /// The request and the line's [`line_event_id`].
    Control(ControlInput, Option<String>),
    /// The response and the line's [`line_event_id`].
    ControlResponse(ControlResponseInput, Option<String>),
    ControlCancel(String),
    KeepAlive,
    EnvironmentUpdate(indexmap::IndexMap<String, String>),
    /// An assistant or system message taken in as history (`print.ts:4042-4051`;
    /// a user line, a tool result's included, is a prompt), and the line as
    /// it was sent: CC echoes an assistant line itself (`:4047-4049`
    /// `output.enqueue(message)`).
    History(Message, serde_json::Value),
    /// A system line `toInternalMessages` maps to nothing — any but a compact
    /// boundary (`mappers.ts:51-69`) — with the line's [`line_event_id`]: it
    /// reaches the stdin loop, which closes its lifecycle (`print.ts:2819-2828`)
    /// and has nothing to take in (`:4041-4046`).
    UnmappedSystem(Option<String>),
    /// A control_response no request waits for, for a tool use not already
    /// resolved: CC hands it to `unexpectedResponseCallback`
    /// (`structuredIO.ts:395-397`), print's orphaned-permission handler.
    OrphanedPermission(ControlResponseInput),
}

pub fn run(config: &CliConfig) -> i32 {
    crate::utils::tls_provider::install_crypto_provider();
    // CC `utils/debug.ts:85-89`: debug output goes to stderr only for
    // `--debug-to-stderr` / `-d2e`, in print as anywhere else; it is not a
    // print default. `--mcp-debug` is declared but read by nothing in CC
    // (`main.tsx:1409-1413`), so it does not turn debug mode on.
    crate::utils::debug::init_from_parts(
        config.debug,
        config.debug_to_stderr,
        config.debug_file.clone(),
        config.debug_filter.as_deref(),
    );
    // CC `main.tsx:883-886`, as in `main::run` (its SIGINT handler returns
    // at once in print mode, `:887-895`, so print registers none).
    crate::utils::process_signals::on_exit(crate::main::reset_cursor);
    crate::utils::secure_storage::keychain_prefetch::start_keychain_prefetch();
    if let Err(error) = crate::main::apply_live_startup_flags(&config.argv) {
        return fail(&error);
    }
    crate::utils::secure_storage::keychain_prefetch::ensure_keychain_prefetch_completed();
    crate::utils::managed_env::apply_safe_config_environment_variables();
    // Maps to CC `entrypoints/init.ts:79` and `:136-150`, as in `main::run`.
    crate::utils::ca_certs_config::apply_extra_ca_certs_from_config();
    // Maps to CC `entrypoints/init.ts:86-87`, as in `main::run`.
    crate::utils::graceful_shutdown::setup_graceful_shutdown();
    crate::utils::mtls::configure_global_mtls();
    crate::utils::proxy::configure_global_agents();
    // Maps to CC `entrypoints/init.ts:186`, as in `main::run`.
    crate::utils::windows_paths::set_shell_if_windows();
    // Maps to CC `entrypoints/init.ts:191-200`, as in `main::run`.
    crate::utils::swarm::team_helpers::register_session_teams_cleanup();
    // PowerShellTool's module-level constant, evaluated where CC first
    // requires the module, as in `main::run`.
    std::sync::LazyLock::force(&crate::tools::powershell_tool::IS_BACKGROUND_TASKS_DISABLED);
    // Maps to CC main.tsx:1273-1274 / setup.ts:371. This headless launcher
    // bypasses main::run, so it must attach the same sink before tool work.
    if let Err(error) = crate::utils::sinks::init_sinks() {
        return fail(&error.to_string());
    }
    // Print mode bypasses the trust dialog and is documented as trusted, so
    // the FULL merged settings env (including project-scoped sources) applies
    // here. Maps to: CC `main.tsx:3657-3660` (and the equivalent
    // non-interactive apply at `main.tsx:2866-2879`).
    crate::utils::managed_env::apply_config_environment_variables();
    // Node writes every `process.env` assignment to the real environment; the
    // carrier does it this once, before the runtime. Print mode has applied
    // the full settings env by now, so the publication includes it.
    crate::utils::process_env::publish_startup_environment();
    // Maps to CC `main.tsx:3052-3071`, before `runHeadless`: the launch model
    // override, in place before any control request can read or move it. The
    // result is `runHeadless`'s `userSpecifiedModel` (`:3928,3952`).
    let user_specified_model = crate::main::apply_headless_launch_model(
        &crate::utils::settings::get_initial_settings(),
        config,
    );
    // CC `main.tsx:3162`, ahead of the headless branch: `--brief` and
    // `CLAUDE_CODE_BRIEF` opt a print session in too.
    crate::main::maybe_activate_brief(config.brief);
    crate::bootstrap::state::set_session_persistence_disabled(
        config.session_persistence == Some(false),
    );

    let format = effective_output_format(config);
    let input_format = config.input_format.as_deref().unwrap_or("text");
    if !matches!(input_format, "text" | "stream-json") {
        return fail(&format!("invalid input format `{input_format}`"));
    }
    if input_format == "stream-json" && format != "stream-json" {
        return fail("--input-format=stream-json requires output-format=stream-json");
    }
    if !matches!(format.as_str(), "text" | "json" | "stream-json") {
        return fail(&format!("unsupported output format `{format}`"));
    }
    if config.permission_prompt_tool.is_some() && format != "stream-json" {
        return fail("--permission-prompt-tool requires output-format=stream-json");
    }
    if config
        .permission_prompt_tool
        .as_deref()
        .is_some_and(|name| name != "stdio")
    {
        return fail("only --permission-prompt-tool=stdio is currently supported");
    }
    if let Err(error) = validate_headless_options(config, &format, input_format) {
        return fail(&error);
    }
    // CC `main.tsx:2108-2170`: the prompt files are read once, at launch,
    // and every ask gets their text; one that cannot be read ends the launch
    // on stderr with 1.
    let config = &match crate::utils::system_prompt::resolve_cli_system_prompts(
        config.system_prompt.as_deref(),
        config.system_prompt_file.as_deref(),
        config.append_system_prompt.as_deref(),
        config.append_system_prompt_file.as_deref(),
    ) {
        Ok((system_prompt, append_system_prompt)) => CliConfig {
            system_prompt,
            system_prompt_file: None,
            append_system_prompt,
            append_system_prompt_file: None,
            ..config.clone()
        },
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let schema = match parse_schema(config.json_schema.as_deref()) {
        Ok(schema) => schema,
        Err(error) => return fail(&error),
    };
    // CC `main.tsx:2818-2825`, as in `main::run`: before setup (whose session
    // switch the resume load below carries) and the first `getCommands()`.
    if crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT").as_deref() != Some("local-agent") {
        crate::plugins::bundled::init_builtin_plugins();
        crate::skills::bundled::init_bundled_skills();
    }
    let resume_seed = if input_format == "stream-json" {
        None
    } else {
        match load_headless_resume(config, &format) {
            Ok(seed) => seed,
            Err(()) => return 1,
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return fail(&format!("failed to initialize async runtime: {error}")),
    };
    // Publish this session runtime as the process runtime (PORTING.md § "Node
    // 异步模型 → tokio" A3: every entrypoint publishes). CC's `void <promise>`
    // detach semantics are process-lifetime in print mode too — cli/print.ts
    // serves the same AgentTool/teammate detach paths as the REPL. Print
    // branches at cli/dispatch.rs BEFORE main.rs::run() ever publishes, and
    // inside tool execution the ambient runtime is a per-query current_thread
    // runtime (`query.rs#spawn_query`), so without this publish
    // `runtime_handle_for_detached_work()` has nothing process-lifetime to
    // hand out and a background Agent in a stream-json multi-turn session dies
    // with its turn (#150, headless re-creation). This current_thread runtime
    // IS the process runtime here: it is block_on-driven for the whole session
    // (both branches below), so tasks spawned onto its handle DO progress.
    // (Secondary native-Rust precedent: grok-build registers its
    // process-lifetime handle from every agent entrypoint, idempotently.)
    crate::utils::process_runtime::set_process_runtime_handle(runtime.handle().clone());
    // Maps to CC `entrypoints/init.ts:110`, as in `main::run`.
    crate::main::start_oauth_account_info_populate(runtime.handle());
    if input_format == "stream-json" {
        if config.prompt.is_some() {
            return fail("--input-format=stream-json reads user messages from stdin");
        }
        return runtime.block_on(run_stream_json(config, schema, user_specified_model));
    }

    let prompt = match read_prompt(config) {
        Ok(prompt) if !prompt.is_empty() => prompt,
        Ok(_) => return fail("print mode requires a prompt on argv or stdin"),
        Err(error) => return fail(&error),
    };
    // CC `print.ts:787-793`, after the resume load and the input check.
    let Some(verbose) = headless_verbose(config, &format) else {
        return fail(STREAM_JSON_REQUIRES_VERBOSE);
    };
    // CC runs text input through the same `runHeadlessStreaming` loop as SDK
    // input (`print.ts:864-886`): the engine yields every SDK message and the
    // output format decides which are written.
    let output: SharedHeadlessOutput =
        std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new(&format, verbose)));
    // CC `print.ts:1129-1140`: rate-limit events join the same outbound
    // queue for every output format.
    let listener_output = output.clone();
    let _rate_limit_listener = SdkRateLimitListener::new(std::sync::Arc::new(move |event| {
        write_output(&listener_output, event);
    }));
    register_permission_mode_status(&output);
    // An invalid `--mcp-config` is a launch error (`main.tsx:2270-2279`):
    // stderr and exit 1, before `run()` and its catch.
    let mcp_configs = match runtime.block_on(resolve_headless_mcp_configs(config)) {
        Ok(mcp_configs) => mcp_configs,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    if let Some(message) = runtime.block_on(headless_org_validation_failure()) {
        eprintln!("{message}");
        return 1;
    }
    let mcp_state = runtime.block_on(connect_headless_mcp(mcp_configs));
    // The command table is the launch's (`main.tsx:2837`), loaded before
    // `run()`, so a failure is not the ask's catch.
    let commands = match runtime.block_on(headless_launch_commands(config, &mcp_state)) {
        Ok(commands) => commands,
        Err(error) => return fail(&error),
    };
    // CC wraps text input in a one-line stream (`print.ts:5207-5220`) that
    // `read()` has finished before the first ask (`structuredIO.ts:247-260`),
    // so a `stdio` ask or an SDK elicitation fails as it is sent (`:480-482`).
    let structured_io = SdkControlBridge::default();
    structured_io.close_input();
    let handle_elicitation = sdk_handle_elicitation(&structured_io);
    let turn_result = TurnResult::default();
    let turn_interruption_state = resume_seed
        .as_ref()
        .and_then(QueryEngineResumeSeed::turn_interruption_state)
        .cloned();
    let mut engine = QueryEngine::new(QueryEngineConfig {
        cli_config: config.clone(),
        schema: schema.clone(),
        resume_seed,
        mcp_state: Some(mcp_state),
        output_sink: Some(headless_engine_sink(output.clone(), turn_result.clone())),
        can_use_tool: get_can_use_tool_fn(
            config.permission_prompt_tool.as_deref(),
            &structured_io,
            on_permission_prompt(),
        ),
        handle_elicitation: handle_elicitation.clone(),
        user_specified_model,
        commands,
    });
    resume_interrupted_turn(&mut engine, turn_interruption_state);
    crate::utils::process_signals::on(
        crate::utils::process_signals::Signal::Int,
        sigint_handler(engine.control_handle()),
    );
    let mut session = HeadlessStreaming::new(
        engine,
        output.clone(),
        structured_io,
        handle_elicitation,
        turn_result,
        SharedSuggestionState::default(),
        text_input_stream(prompt),
        config.replay_user_messages,
        config.workload.clone(),
    );
    if let Err(error) = runtime.block_on(session.read_input()) {
        json_line(ask_error_result(&error));
        return 1;
    }
    output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(config)
}

/// Maps to: CC `print.ts:1169-1192`: with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN`
/// set to any non-empty value, a resumed session that was interrupted drops
/// the interrupted message with the sentinel after it and queues the
/// message's content as a prompt again, so the model sees it once. Nothing
/// runs it here: the first user line or an initialize does (`:2911-2916`).
/// The content is queued as it is (`:1189`), blocks included, and the ask
/// keeps them (`processTextPrompt.ts:89-94`).
fn resume_interrupted_turn(
    engine: &mut QueryEngine,
    state: Option<crate::utils::conversation::TurnInterruptionState>,
) {
    use crate::utils::process_env::JsTruthy as _;
    let Some(crate::utils::conversation::TurnInterruptionState::InterruptedPrompt { message }) =
        state
    else {
        return;
    };
    if crate::utils::process_env::var("CLAUDE_CODE_RESUME_INTERRUPTED_TURN")
        .truthy()
        .is_none()
    {
        return;
    }
    crate::utils::debug::log_for_debugging(
        "[print.ts] Auto-resuming interrupted turn (kind: interrupted_prompt)",
    );
    if let Some(uuid) = message.get("uuid").and_then(serde_json::Value::as_str) {
        engine.remove_interrupted_message(uuid);
    }
    let (text, blocks) = match message.pointer("/message/content") {
        Some(serde_json::Value::String(text)) => (text.clone(), None),
        Some(serde_json::Value::Array(blocks)) => (
            blocks
                .iter()
                .filter(|block| {
                    block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                })
                .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            Some(blocks.clone()),
        ),
        _ => (String::new(), None),
    };
    crate::utils::message_queue_manager::enqueue(
        crate::utils::message_queue_manager::QueuedCommand {
            value_blocks: blocks,
            uuid: Some(uuid::Uuid::new_v4().to_string()),
            ..crate::utils::message_queue_manager::QueuedCommand::new(text, "prompt")
        },
    );
}

/// Maps to: CC `print.ts:5207-5225`, `getStructuredIO` with a string: the
/// prompt as a one-line stream — a user message without a uuid — that ends
/// after it, or no line at all when the prompt is only whitespace.
fn text_input_stream(prompt: String) -> async_channel::Receiver<Result<StructuredInput, String>> {
    use crate::utils::string_utils::JsTrim as _;
    let (line, input) = async_channel::bounded(1);
    if !prompt.js_trim().is_empty() {
        let _ = line.try_send(Ok(StructuredInput::User(UserInput {
            text: prompt.clone(),
            blocks: None,
            uuid: None,
            timestamp: None,
            message: serde_json::json!({"role": "user", "content": prompt}),
            priority: crate::utils::message_queue_manager::QueuePriority::Next,
        })));
    }
    // The only sender goes here, which ends the stream.
    input
}

/// Maps to: CC `print.ts:2424-2452`, `run()`'s catch: the ask threw, so an
/// error result goes straight to stdout through `structuredIO.write`,
/// whatever the output format, and the process shuts down with 1
/// (`gracefulShutdownSync(1)`).
fn ask_error_result(error: &str) -> serde_json::Value {
    let mut errors = vec![error.to_string()];
    errors.extend(
        crate::utils::log::get_in_memory_errors()
            .into_iter()
            .map(|error| error.error),
    );
    serde_json::json!({
        "type": "result",
        "subtype": "error_during_execution",
        "duration_ms": 0,
        "duration_api_ms": 0,
        "is_error": true,
        "num_turns": 0,
        "stop_reason": null,
        "session_id": crate::bootstrap::state::get_session_id(),
        "total_cost_usd": 0,
        "usage": crate::query_engine::sdk_usage_value(&crate::services::api::logging::EMPTY_USAGE),
        "modelUsage": {},
        "permission_denials": [],
        "uuid": uuid::Uuid::new_v4().to_string(),
        "errors": errors,
    })
}

const STREAM_JSON_REQUIRES_VERBOSE: &str =
    "When using --print, --output-format=stream-json requires --verbose";

/// The `verbose` print runs with — CC `main.tsx:1848` `options.verbose ??
/// getGlobalConfig().verbose` — or `None` when stream-json output lacks it
/// (`print.ts:787-793`).
fn headless_verbose(config: &CliConfig, format: &str) -> Option<bool> {
    let verbose = config.verbose
        || crate::utils::config::load_global_config()
            .verbose
            .unwrap_or(false);
    (format != "stream-json" || verbose).then_some(verbose)
}

/// CC `runHeadless`'s output loop (`print.ts:847-953`): every SDK message
/// the engine yields passes through here. stream-json (which requires
/// `--verbose`) writes it at once; json `--verbose` keeps them all for one
/// array; the last one that is not control traffic or a stream event is
/// what json prints otherwise.
///
/// Not ported: the `STREAMLINED_OUTPUT` transformer branch (`:854-883`,
/// `CLAUDE_CODE_STREAMLINED_OUTPUT` with stream-json; `utils/
/// streamlinedTransform.ts`), so that env var leaves stream-json unchanged.
struct HeadlessOutput {
    format: String,
    verbose: bool,
    messages: Vec<serde_json::Value>,
    last_message: Option<serde_json::Value>,
    /// Every message written, in order, for tests to read.
    #[cfg(test)]
    written: Vec<serde_json::Value>,
}

/// The one output queue of a session: the engine's sink and everything
/// written beside it (`output.enqueue`).
type SharedHeadlessOutput = std::sync::Arc<std::sync::Mutex<HeadlessOutput>>;

/// Maps to: CC `print.ts:1052-1082`: the store's onChange mode diff
/// (`onChangeAppState.ts:65-92`) reaches the output as a status line, for
/// every path that changes the mode — Shift+Tab, ExitPlanMode, `/plan`,
/// rewind, `set_permission_mode`, the query loop — and only for the modes
/// the SDK exposes.
fn register_permission_mode_status(output: &SharedHeadlessOutput) {
    let output = output.clone();
    crate::utils::session_state::set_permission_mode_changed_listener(Some(std::sync::Arc::new(
        move |mode| {
            use crate::types::permissions::PermissionMode;
            let exposed = match mode {
                PermissionMode::Default
                | PermissionMode::AcceptEdits
                | PermissionMode::BypassPermissions
                | PermissionMode::Plan
                | PermissionMode::DontAsk => true,
                PermissionMode::Auto => crate::utils::feature_flags::feature_enabled(
                    crate::utils::feature_flags::FeatureFlag::TranscriptClassifier,
                ),
                _ => false,
            };
            if exposed {
                write_output(
                    &output,
                    serde_json::json!({
                        "type": "system",
                        "subtype": "status",
                        "status": null,
                        "permissionMode":
                            crate::utils::permissions::permission_mode::permission_mode_internal_name(mode),
                        "uuid": uuid::Uuid::new_v4().to_string(),
                        "session_id": crate::bootstrap::state::get_session_id(),
                    }),
                );
            }
        },
    )));
}

fn write_output(output: &SharedHeadlessOutput, message: serde_json::Value) {
    output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .write(message);
}

impl HeadlessOutput {
    fn new(format: &str, verbose: bool) -> Self {
        Self {
            format: format.to_string(),
            verbose,
            messages: Vec::new(),
            last_message: None,
            #[cfg(test)]
            written: Vec::new(),
        }
    }

    fn write(&mut self, message: serde_json::Value) {
        #[cfg(test)]
        self.written.push(message.clone());
        if self.format == "stream-json" && self.verbose {
            json_line(message.clone());
        }
        // `:892-914`: control traffic, stream events and the SDK-only system
        // events stay out of `messages` and `lastMessage`.
        let message_type = message.get("type").and_then(serde_json::Value::as_str);
        let subtype = message.get("subtype").and_then(serde_json::Value::as_str);
        let excluded = matches!(
            message_type,
            Some(
                "control_response"
                    | "control_request"
                    | "control_cancel_request"
                    | "stream_event"
                    | "keep_alive"
                    | "streamlined_text"
                    | "streamlined_tool_use_summary"
                    | "prompt_suggestion"
            )
        ) || (message_type == Some("system")
            && matches!(
                subtype,
                Some(
                    "session_state_changed"
                        | "task_notification"
                        | "task_started"
                        | "task_progress"
                        | "post_turn_summary"
                )
            ));
        if excluded {
            return;
        }
        // `needsFullArray` (`:851`).
        if self.format == "json" && self.verbose {
            self.messages.push(message.clone());
        }
        self.last_message = Some(message);
    }

    /// `:917-974`, the end of `runHeadless`: json and text print from the
    /// last message, and the exit code is that result's `is_error`.
    ///
    /// Without a result to print, CC throws `No messages returned` inside the
    /// `void`-called `runHeadless` (`main.tsx:3928`): an unhandled rejection,
    /// which is only logged. Nothing is printed and the shutdown that would
    /// set the exit code never runs, so the process ends with 0.
    fn finish(&self, config: &CliConfig) -> i32 {
        let printed = match self.format.as_str() {
            "json" => self.final_json().map(|value| {
                if let Some(value) = value {
                    stdout_json_line(value);
                }
            }),
            "stream-json" => Ok(()),
            _ => self.final_text(config).map(|text| {
                use std::io::Write;
                let mut stdout = std::io::stdout().lock();
                let _ = stdout.write_all(text.as_bytes());
                let _ = stdout.flush();
            }),
        };
        if let Err(error) = printed {
            crate::utils::debug::log_for_debugging(&error);
            return 0;
        }
        // `:972-974`.
        i32::from(
            self.last_result().is_some_and(|result| {
                result.get("is_error") == Some(&serde_json::Value::Bool(true))
            }),
        )
    }

    fn last_result(&self) -> Option<&serde_json::Value> {
        self.last_message.as_ref().filter(|message| {
            message.get("type").and_then(serde_json::Value::as_str) == Some("result")
        })
    }

    /// `:931-956`: what text prints — the success result, with a newline
    /// when it has none, or one short line per error subtype, written as is.
    fn final_text(&self, config: &CliConfig) -> Result<String, String> {
        let result = self
            .last_result()
            .ok_or_else(|| "No messages returned".to_string())?;
        // `${options.maxTurns}` / `${options.maxBudgetUsd}`: the parsed
        // Number, or `undefined`.
        let option_number = |value: Option<&str>| {
            value.map_or_else(
                || "undefined".to_string(),
                |value| {
                    crate::utils::zod::javascript_number_to_string(
                        crate::utils::string_utils::js_string_to_number(value),
                    )
                },
            )
        };
        Ok(
            match result.get("subtype").and_then(serde_json::Value::as_str) {
                Some("success") => {
                    let text = result
                        .get("result")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    if text.ends_with('\n') {
                        text.to_string()
                    } else {
                        format!("{text}\n")
                    }
                }
                Some("error_during_execution") => "Execution error".to_string(),
                Some("error_max_turns") => format!(
                    "Error: Reached max turns ({})",
                    option_number(config.max_turns.as_deref())
                ),
                Some("error_max_budget_usd") => format!(
                    "Error: Exceeded USD budget ({})",
                    option_number(config.max_budget_usd.as_deref())
                ),
                Some("error_max_structured_output_retries") => {
                    "Error: Failed to provide valid structured output after maximum retries"
                        .to_string()
                }
                _ => String::new(),
            },
        )
    }

    /// `:919-928`: what json prints at the end — the final result, or with
    /// `--verbose` every message as one array. stream-json has written
    /// everything already, and text output is printed by [`Self::finish`],
    /// so both have nothing left.
    fn final_json(&self) -> Result<Option<serde_json::Value>, String> {
        if self.format != "json" {
            return Ok(None);
        }
        let Some(last_message) = self.last_message.as_ref().filter(|message| {
            message.get("type").and_then(serde_json::Value::as_str) == Some("result")
        }) else {
            return Err("No messages returned".to_string());
        };
        Ok(Some(if self.verbose {
            serde_json::Value::Array(self.messages.clone())
        } else {
            last_message.clone()
        }))
    }
}

/// Maps to: CC `cli/print.ts:4893-5197` `loadInitialMessages`, the
/// `--continue` and `--resume` branches (teleport is not ported).
///
/// `Ok(None)` is a fresh session, whose SessionStart('startup') hooks the
/// QueryEngine runs. `Err(())` means the run ends with exit code 1 after the
/// failure was reported the way CC reports it (`emitLoadError`). Both
/// branches load through `loadConversationForResume`, which runs the
/// SessionStart('resume') hooks and appends their messages.
///
/// Deviation: CC's loader throws on some malformed transcripts (an
/// attachment row without `attachment`, a user/assistant row without
/// `message`, a snapshot row without `snapshot`), which its `catch` arms
/// turn into `Failed to resume session: …` for `-r` and a silent exit 1 for
/// `-c` (`:5178-5187`, `:4981-4985`). The port's loader tolerates them and
/// resumes, so those arms have no counterpart here.
///
/// Sessions come from the original cwd's project directory
/// (`sessionStorage.ts:2560-2561`), as in the interactive launch. Unlike the
/// interactive `processResumedConversation`, print only switches the session,
/// resets the file pointer and restores state and metadata: it does not enter
/// the session's worktree, adopt its file or restore its cost.
fn load_headless_resume(
    config: &CliConfig,
    output_format: &str,
) -> Result<Option<QueryEngineResumeSeed>, ()> {
    // `--from-pr` is read only by the interactive launch (`main.tsx:4572`);
    // print ignores it.
    //
    // CC `setup.ts:82-84` with `main.tsx:2833`: a valid custom ID is the
    // session's before anything loads.
    if let Some(session_id) = config
        .session_id
        .as_ref()
        .filter(|id| crate::utils::session_storage::validate_uuid(id))
    {
        crate::bootstrap::state::switch_session(session_id.clone(), None);
    }

    // CC `:4907-4986`: a `--continue` that finds nothing falls through.
    if config.continue_session
        && let Some(result) =
            crate::utils::conversation_recovery::load_conversation_for_resume(None, None)
    {
        return Ok(Some(resumed_seed(config, result)));
    }

    // CC `:5025-5187`. `-r, --resume [value]` parses with `value => value ||
    // true` (`main.tsx:1555-1558`), so a bare or empty value is `true`, which
    // `parseSessionIdentifier` sees as `''`; Rust keeps it as `Some("")`.
    let Some(resume) = config.resume.as_deref() else {
        return Ok(None);
    };
    let Some(parsed) = crate::utils::session_url::parse_session_identifier(resume) else {
        let mut message = "Error: --resume requires a valid session ID when used with --print. Usage: claude -p --resume <session-id>".to_string();
        if !resume.is_empty() {
            message.push_str(&format!(
                ". Session IDs must be in UUID format (e.g., 550e8400-e29b-41d4-a716-446655440000). Provided value \"{resume}\" is not a valid UUID"
            ));
        }
        emit_load_error(&message, output_format);
        return Err(());
    };
    let use_ccr_v2 = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_USE_CCR_V2").as_deref(),
    );
    // CCR v2 hydration (`:5047-5060`) and Session Ingress hydration for URLs
    // (`:5061-5070`) are not ported: the load below then finds nothing.
    // `:5074-5078`: `parsedSessionId.jsonlFile || undefined`.
    let result = crate::utils::conversation_recovery::load_conversation_for_resume(
        Some(
            crate::utils::conversation_recovery::ResumeSource::SessionId(parsed.session_id.clone()),
        ),
        parsed
            .jsonl_file
            .as_deref()
            .filter(|path| !path.is_empty())
            .map(std::path::Path::new),
    );
    // `:5080-5103`: an empty load counts as none. Its messages include the
    // SessionStart('resume') hooks' output, so an empty `.jsonl` chain still
    // resumes when a hook added something. A URL or CCR v2 resume starts
    // fresh (SessionStart 'startup'); otherwise it is an error.
    let Some(result) = result.filter(|result| !result.messages.is_empty()) else {
        if parsed.is_url || use_ccr_v2 {
            return Ok(None);
        }
        emit_load_error(
            &format!(
                "No conversation found with session ID: {}",
                parsed.session_id
            ),
            output_format,
        );
        return Err(());
    };
    Ok(Some(resumed_seed(config, result)))
}

/// Maps to: CC `sigintHandler` (`print.ts:1022-1034`), "Ctrl+C in -p mode":
/// abort the in-flight query, then shut down gracefully — session state is
/// persisted, and a failsafe force-exits if cleanup hangs.
///
/// The shutdown is started first: CC's abort and `void gracefulShutdown(0)`
/// run in one turn of the event loop, so the aborted query cannot reach its
/// exit before the shutdown is in progress. Here the query runs on another
/// thread, which defers to the shutdown only once it is marked.
fn sigint_handler(
    control: crate::query_engine::QueryEngineControl,
) -> impl Fn() + Send + Sync + 'static {
    move || {
        crate::utils::graceful_shutdown::graceful_shutdown(0, "other");
        control.interrupt();
    }
}

/// The shared tail of CC's `--continue` and `--resume` print branches
/// (`print.ts:4917-4978`, `:5122-5177`) on what `loadConversationForResume`
/// returned: the plan is already copied, the skills restored and the
/// SessionStart('resume') hooks' messages appended.
fn resumed_seed(
    config: &CliConfig,
    mut loaded: crate::utils::session_restore::ResumeLoadResult,
) -> QueryEngineResumeSeed {
    // Coordinator mode follows the resumed session's, under the build
    // feature (`:4917-4943`).
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
    ) && let Some(warning) =
        crate::coordinator::coordinator_mode::match_session_mode(loaded.mode.as_deref())
    {
        eprintln!("{warning}");
    }
    // Reuse the resumed session's ID (`:4945-4955`), when truthy.
    if !config.fork_session
        && let Some(session_id) = loaded.session_id.as_deref().filter(|id| !id.is_empty())
    {
        let project_dir = loaded
            .full_path
            .as_deref()
            .and_then(|path| std::path::Path::new(path).parent())
            .map(std::path::Path::to_path_buf);
        crate::bootstrap::state::switch_session(session_id.to_string(), project_dir);
        if !crate::bootstrap::state::is_session_persistence_disabled() {
            crate::utils::session_storage::reset_session_file_pointer();
        }
    }
    // `restoreSessionMetadata(forkSession ? { ...result, worktreeSession:
    // undefined } : result)` (`:4958-4963`).
    crate::utils::session_storage::restore_session_metadata(
        &crate::utils::session_storage::SessionMetadataCache {
            session_id: crate::bootstrap::state::get_session_id(),
            custom_title: loaded.custom_title.clone(),
            tag: loaded.tag.clone(),
            agent_name: loaded.agent_name.clone(),
            agent_color: loaded.agent_color.clone(),
            agent_setting: loaded.agent_setting.clone(),
            mode: loaded.mode.clone(),
            worktree_session: (!config.fork_session)
                .then(|| loaded.worktree_session.clone())
                .flatten(),
            last_prompt: None,
            pr_number: loaded.pr_number,
            pr_url: loaded.pr_url.clone(),
            pr_repository: loaded.pr_repository.clone(),
        },
    );
    // Write the mode entry for the resumed session (`:4965-4972`).
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
    ) {
        crate::utils::session_storage::save_mode(
            if crate::coordinator::coordinator_mode::is_coordinator_mode() {
                "coordinator"
            } else {
                "normal"
            },
        );
    }
    // `restoreSessionStateFromLog` (`:4957`, `:5157`) runs for a fork too:
    // file history, context collapse and, unless todo v2 is on (it is off in
    // print by default, `tasks.ts:133-139`), the transcript's todos, which it
    // keys by `getSessionId()` at that point (the resumed ID, or the fork's
    // own). It restores nothing else: no standalone agent context. The
    // restored todos only reach `ResumeRestoreStores` here; nothing in print
    // moves them into `AppState.todos` yet, unlike CC
    // (`sessionRestore.ts:138-148`). Print keeps no bash tools (CC tracks them
    // in the REPL only, `REPL.tsx:2594-2624`).
    loaded.session_id = Some(crate::bootstrap::state::get_session_id());
    loaded.agent_name = None;
    loaded.agent_color = None;
    if !crate::utils::tasks::is_todo_v2_enabled() {
        loaded.todos =
            crate::utils::session_restore::extract_todos_from_transcript(&loaded.entries);
    }
    // CC `print.ts:1151` `extractReadFilesFromMessages(initialMessages, cwd(),
    // …)`: `cwd` is `process.cwd()` (`:132`), and print restores no worktree.
    loaded.read_file_state = crate::utils::query_helpers::extract_read_files_from_messages(
        &loaded.entries,
        &crate::utils::fs_operations::path::process_cwd()
            .unwrap_or_else(|_| crate::bootstrap::state::get_original_cwd())
            .display()
            .to_string(),
        crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
    );
    // The resumed agent setting is applied only when neither `--agent` nor a
    // main-thread agent type is set (`print.ts:707-726`); both are
    // truthiness tests, so `--agent ""` does not block it. The main-thread
    // agent stays the current definition, as the launch state has it.
    let agent_definitions =
        crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(
            &crate::utils::cwd::get_cwd(),
        );
    let main_thread_agent_type = crate::bootstrap::state::get_main_thread_agent_type()
        .filter(|agent_type| !agent_type.is_empty());
    let main_thread_agent = main_thread_agent_type.as_deref().and_then(|agent_type| {
        agent_definitions
            .active_agents
            .iter()
            .find(|agent| agent.agent_type == agent_type)
            .cloned()
            .map(std::sync::Arc::new)
    });
    if config
        .agent
        .as_deref()
        .is_some_and(|agent| !agent.is_empty())
        || main_thread_agent_type.is_some()
    {
        loaded.agent_setting = None;
    }
    let processed = crate::utils::session_restore::ProcessedResume::from_load_result(
        loaded,
        main_thread_agent,
        std::sync::Arc::new(agent_definitions),
    );
    // Every record hands the whole conversation to the transcript, as CC's
    // `recordTranscript(messages)` does (`QueryEngine.ts:450-452`): rows
    // already in this session's file are skipped, the rest (the hooks'
    // messages, the deserialization's continuation and sentinel, or all of a
    // fork or a `.jsonl` source) are written.
    QueryEngineResumeSeed::new(processed.messages.as_ref().clone(), Some(processed))
}

/// Maps to: CC `cli/print.ts:4841-4866` `emitLoadError`.
fn emit_load_error(message: &str, output_format: &str) {
    if output_format == "stream-json" {
        let error_result = serde_json::json!({
            "type": "result",
            "subtype": "error_during_execution",
            "duration_ms": 0,
            "duration_api_ms": 0,
            "is_error": true,
            "num_turns": 0,
            "stop_reason": null,
            "session_id": crate::bootstrap::state::get_session_id(),
            "total_cost_usd": 0,
            // CC `services/api/emptyUsage.ts:8-22` `EMPTY_USAGE`.
            "usage": crate::query_engine::sdk_usage_value(&crate::services::api::logging::EMPTY_USAGE),
            "modelUsage": {},
            "permission_denials": [],
            "uuid": uuid::Uuid::new_v4().to_string(),
            "errors": [message],
        });
        // `process.stdout.write(jsonStringify(errorResult) + '\n')` (`:4862`).
        stdout_json_line(error_result);
    } else {
        eprintln!("{message}");
    }
}

/// The MCP servers a headless launch starts with, the launch's
/// configuration checked: an error is a launch error, the whole line written
/// to stderr before the process exits 1, as `main.tsx:2270-2300` writes it.
/// Connecting them is [`connect_headless_mcp`] (`:3819` `connectMcpBatch`),
/// after the organization check (`:3685`).
async fn resolve_headless_mcp_configs(
    config: &CliConfig,
) -> Result<indexmap::IndexMap<String, crate::services::mcp::types::ScopedMcpServerConfig>, String>
{
    let (startup, warnings) = crate::main::resolve_mcp_startup_config(config)?;
    for warning in warnings {
        crate::utils::debug::log_for_debugging(&warning);
    }
    // CC reads `getCurrentProjectConfig()`: keyed by the project path, not cwd.
    let project = crate::utils::config::get_current_project_config();
    let mut configs = if startup.strict || startup.bare {
        indexmap::IndexMap::new()
    } else {
        crate::services::mcp::config::get_all_mcp_configs(&project)
            .await
            .map_err(|error| format!("Error: {error}"))?
            .servers
    };
    configs.extend(startup.dynamic);
    Ok(configs)
}

/// Maps to `main.tsx:3790-3819#connectMcpBatch`: the headless launch's MCP
/// servers connected, awaited before the engine starts.
async fn connect_headless_mcp(
    configs: indexmap::IndexMap<String, crate::services::mcp::types::ScopedMcpServerConfig>,
) -> crate::state::app_state_store::McpState {
    if configs.is_empty() {
        return crate::state::app_state_store::McpState::default();
    }
    // Maps to main.tsx#connectMcpBatch: seed pending clients in configuration
    // order before any callback; print awaits completion before exposing state
    // to the existing native QueryEngine startup boundary.
    let state = std::sync::Mutex::new(crate::state::app_state_store::McpState {
        clients: crate::utils::process_env::ecmascript_object_entries(&configs)
            .into_iter()
            .map(|(name, config)| {
                crate::services::mcp::client::McpConnectionDiscovery::pending(name, config).server
            })
            .collect(),
        ..Default::default()
    });
    crate::services::mcp::client::get_mcp_tools_commands_and_resources(
        |discovery| apply_headless_mcp_connection_attempt(&mut state.lock().unwrap(), discovery),
        &configs,
    )
    .await;
    state.into_inner().unwrap()
}

/// Native extraction of `main.tsx:3790-3809#connectMcpBatch`'s callback at
/// the existing print startup bridge: preserve client positions and first
/// tool/command names, rather than sorting a completed discovery array.
fn apply_headless_mcp_connection_attempt(
    state: &mut crate::state::app_state_store::McpState,
    discovery: impl Into<crate::services::mcp::client::McpConnectionDiscovery>,
) {
    let crate::services::mcp::client::McpConnectionDiscovery {
        server,
        tools,
        commands,
        ..
    } = discovery.into();
    if let Some(existing) = state
        .clients
        .iter_mut()
        .find(|existing| existing.name() == server.name())
    {
        *existing = server;
    } else {
        state.clients.push(server);
    }
    state.tools.extend(tools);
    let mut tool_names = std::collections::HashSet::new();
    state
        .tools
        .retain(|tool| tool_names.insert(tool.name.clone()));
    state.commands.extend(commands);
    let mut command_names = std::collections::HashSet::new();
    state
        .commands
        .retain(|command| command_names.insert(command.name.clone()));
}

/// Maps to CC `main.tsx:3683-3689`: a non-interactive session checks the
/// active token's organization against the policy's forceLoginOrgUUID
/// before it loads its commands; a failure is the message on stderr and
/// exit code 1, as an invalid `--mcp-config` is.
async fn headless_org_validation_failure() -> Option<String> {
    let result = crate::utils::auth::validate_force_login_org()
        .await
        .map_err(|error| error.to_string());
    crate::main::org_validation_failure(Some(&result))
}

/// The commands headless mode starts with: the launch's `getCommands(cwd)`
/// (`main.tsx:2837`) filtered for headless use (`main.tsx:3691-3699`), then
/// the MCP commands already connected, appended without dedupe
/// (`print.ts:867`).
///
/// CC reads that cwd with `getCwd()` before `setup()` (`main.tsx:2817`), or
/// after it when setup entered a worktree. The port loads the table once
/// print starts, after setup and the resume load, from the same `getCwd()`.
async fn headless_launch_commands(
    config: &CliConfig,
    mcp_state: &crate::state::app_state_store::McpState,
) -> Result<std::sync::Arc<Vec<crate::commands::Command>>, String> {
    let cwd = crate::utils::cwd::get_cwd();
    // A4: source command loading is awaited; the process executor must stay
    // available for the canonical plugin promises while it runs.
    let commands = tokio::task::spawn_blocking(move || crate::commands::get_commands(&cwd))
        .await
        .map_err(|error| error.to_string())?;
    let mut commands = crate::main::headless_commands(&commands, config.disable_slash_commands);
    commands.extend(mcp_state.commands.iter().cloned());
    Ok(std::sync::Arc::new(commands))
}

/// Maps to: CC `cli/print.ts:4267-4334` `getCanUseToolFn(permissionPromptToolName,
/// structuredIO, ...)` — print's `canUseTool`.
///
/// `stdio` is `structuredIO.createCanUseTool` (`:4273-4275`). With no prompt
/// tool it is the bare `forceDecision ?? hasPermissionsToUseTool`
/// (`:4276-4293`), whose `ask` the tool use reports as a refusal
/// (`toolExecution.ts:995-1035`). The third form, an MCP tool named by
/// `--permission-prompt-tool` (`createCanUseToolWithPermissionPrompt`,
/// `:4294-4330`), is not ported; the launch refuses such a name.
fn get_can_use_tool_fn(
    permission_prompt_tool: Option<&str>,
    structured_io: &SdkControlBridge,
    on_permission_prompt: crate::cli::structured_io::OnPermissionPrompt,
) -> crate::tool::CanUseToolCallback {
    match permission_prompt_tool {
        Some("stdio") => crate::cli::structured_io::create_can_use_tool(
            structured_io.clone(),
            Some(on_permission_prompt),
        ),
        _ => crate::tool::CanUseToolCallback::new_async_fallible(
            |tool, input, context, assistant_message, tool_use_id, force_decision| {
                Box::pin(async move {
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
                })
            },
        ),
    }
}

/// Maps to: CC `print.ts:808-819` `onPermissionPrompt`: a permission prompt
/// sent to the SDK puts the session in `requires_action` with its details.
/// (`COMMIT_ATTRIBUTION`'s prompt count, the gated half, is not ported.)
fn on_permission_prompt() -> crate::cli::structured_io::OnPermissionPrompt {
    std::sync::Arc::new(|details| {
        crate::utils::session_state::notify_session_state_changed(
            crate::utils::session_state::SessionState::RequiresAction,
            Some(&details),
        );
    })
}

/// Maps to: CC `print.ts:2189-2198`, the `handleElicitation` print hands
/// every ask: `structuredIO.handleElicitation(serverName, params.message,
/// undefined, elicitSignal, params.mode, params.url, elicitationId)`. With
/// text input the bridge's input has already closed, so it cancels at once
/// (`structuredIO.ts:480-482`).
fn sdk_handle_elicitation(bridge: &SdkControlBridge) -> crate::tool::HandleElicitationCallback {
    let bridge = bridge.clone();
    crate::tool::HandleElicitationCallback::new(move |server_name, params, signal| {
        let bridge = bridge.clone();
        Box::pin(
            async move { request_sdk_elicitation(&bridge, &server_name, params, &signal).await },
        )
    })
}

/// The servers [`register_elicitation_handlers`] has registered (CC
/// `elicitationRegistered`, `print.ts`), for the life of the print session.
type ElicitationRegistered = std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>;

/// CC `feature('KAIROS') || feature('KAIROS_CHANNELS')`, the build gate of
/// print's channel registration (`print.ts:4674`, `:4789`).
fn channels_built() -> bool {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosChannels)
}

/// What `gateChannelServer` reads, read now (the session's `--channels`
/// list included).
fn channel_gate_context() -> crate::services::mcp::channel_notification::ChannelRuntimeGateContext {
    let policy_settings = crate::utils::settings::get_settings_for_source(
        crate::utils::settings::constants::SettingSource::Policy,
    );
    crate::services::mcp::channel_notification::channel_gate_context_from_readonly_runtime(
        policy_settings.as_ref(),
    )
}

/// Whether the server declared `experimental['claude/channel']`, the gate's
/// first check (`channelNotification.ts:200`).
fn declares_channel_capability(
    connected: &crate::services::mcp::types::ConnectedMcpServer,
) -> bool {
    use crate::services::mcp::channel_notification::CHANNEL_EXPERIMENTAL_CAPABILITY;
    connected
        .capabilities
        .experimental
        .as_ref()
        .is_some_and(|experimental| experimental.contains_key(CHANNEL_EXPERIMENTAL_CAPABILITY))
}

/// CC `gateChannelServer(name, capabilities, pluginSource)` for a connected
/// server, on the inputs `context` holds.
fn gate_channel_connection(
    connected: &crate::services::mcp::types::ConnectedMcpServer,
    context: &crate::services::mcp::channel_notification::ChannelRuntimeGateContext,
) -> crate::services::mcp::channel_notification::ChannelGateResult {
    crate::services::mcp::channel_notification::gate_channel_server_from_context(
        &connected.name,
        declares_channel_capability(connected),
        context.channels_enabled,
        context.has_claude_ai_oauth,
        context.subscription.as_deref(),
        context.policy_channels_enabled,
        &context.session_channels,
        connected.config.plugin_source.as_deref(),
        &context.allowlist,
    )
}

/// The channel message handler print binds (`print.ts:4733-4758`,
/// `:4809-4834`): each message logged and queued as the interactive register
/// block queues it — a meta prompt at `next` from the channel (`origin:
/// {kind: 'channel', server}`), not a slash command
/// (`enqueue_channel_message_notification`) — for the drain to take between
/// turns, or a running turn to take as a `queued_command` attachment, which
/// the origin words as channel content. `tengu_mcp_channel_message` is
/// analytics, not ported.
fn set_channel_message_handler(connected: &crate::services::mcp::types::ConnectedMcpServer) {
    use crate::services::mcp::channel_notification::{
        CHANNEL_MESSAGE_NOTIFICATION_METHOD, enqueue_channel_message_notification,
        parse_channel_message_notification_params,
    };
    use futures::FutureExt as _;
    let name = connected.name.clone();
    connected
        .client
        .set_notification_handler(CHANNEL_MESSAGE_NOTIFICATION_METHOD, move |params| {
            match parse_channel_message_notification_params(params.as_ref()) {
                Ok(parsed) => {
                    // CC `content.slice(0, 80)`: UTF-16 code units.
                    let preview = String::from_utf16_lossy(
                        &parsed.content.encode_utf16().take(80).collect::<Vec<_>>(),
                    );
                    crate::utils::log::log_mcp_debug(
                        &name,
                        &format!("notifications/claude/channel: {preview}"),
                    );
                    enqueue_channel_message_notification(
                        &name,
                        &parsed.content,
                        parsed.meta.as_ref(),
                    );
                }
                Err(error) => {
                    tracing::warn!(server = %name, error = %error, "invalid MCP channel notification");
                }
            }
            futures::future::ready(()).boxed()
        });
}

/// Maps to: CC `print.ts:4662-4768` `handleChannelEnable`, the
/// `channel_enable` control request (`:3297-3309`): refused in a build
/// without channels (`:4674-4676`), otherwise [`enable_channel`] decides and
/// this answers (`:4760-4767`).
fn handle_channel_enable(
    request_id: &str,
    server_name: Option<&serde_json::Value>,
    connection_pool: &[crate::services::mcp::types::McpServerConnection],
) {
    if !channels_built() {
        control_error(request_id, "channels feature not available in this build");
        return;
    }
    match enable_channel(server_name, connection_pool, channel_gate_context) {
        Ok(()) => control_success(request_id, None),
        Err(error) => control_error(request_id, &error),
    }
}

/// CC `handleChannelEnable` past its build gate (`print.ts:4678-4758`): the
/// connected server the request's `serverName` names (`c.name ===
/// serverName`: only a string names one; the error prints the value as JS
/// does, `undefined` when absent); its plugin source with a marketplace; the
/// `{plugin, marketplace}` entry appended to the session's `--channels`
/// list unless it is there; the gate on the inputs `gate_context` reads once
/// the entry is in — a skip removes the entry it appended and answers with
/// the reason; a register binds the channel handler. `Err` is the error
/// answer's message. `tengu_mcp_channel_enable` is analytics, not ported.
fn enable_channel(
    server_name: Option<&serde_json::Value>,
    connection_pool: &[crate::services::mcp::types::McpServerConnection],
    gate_context: impl FnOnce() -> crate::services::mcp::channel_notification::ChannelRuntimeGateContext,
) -> Result<(), String> {
    use crate::bootstrap::state::{ChannelEntry, get_allowed_channels, set_allowed_channels};
    // `:4680-4685`: only a connected client has a client to bind.
    let wanted = server_name.and_then(serde_json::Value::as_str);
    let connected = connection_pool
        .iter()
        .find_map(|connection| {
            connection
                .as_connected()
                .filter(|connected| Some(connected.name.as_str()) == wanted)
        })
        .ok_or_else(|| {
            format!(
                "server {} is not connected",
                server_name.map_or_else(|| "undefined".to_string(), crate::utils::zod::js_string)
            )
        })?;
    let server_name = connected.name.as_str();
    // `:4687-4696`.
    let plugin_source = connected.config.plugin_source.as_deref();
    let parsed =
        plugin_source.map(crate::utils::plugins::plugin_identifier::parse_plugin_identifier);
    let Some((name, marketplace)) = parsed.and_then(|parsed| {
        parsed
            .marketplace
            .filter(|marketplace| !marketplace.is_empty())
            .map(|marketplace| (parsed.name, marketplace))
    }) else {
        return Err(format!(
            "server {server_name} is not plugin-sourced; channel_enable requires a marketplace plugin"
        ));
    };
    // `:4698-4711`: appended once.
    let prior = get_allowed_channels();
    let already = prior.iter().any(|existing| {
        matches!(existing, ChannelEntry::Plugin { name: existing_name, marketplace: existing_marketplace, .. }
            if *existing_name == name && *existing_marketplace == marketplace)
    });
    if !already {
        let mut channels = prior.clone();
        channels.push(ChannelEntry::plugin(name, marketplace, false));
        set_allowed_channels(channels);
    }
    // `:4713-4722`.
    if let crate::services::mcp::channel_notification::ChannelGateResult::Skip { reason, .. } =
        gate_channel_connection(connected, &gate_context())
    {
        if !already {
            set_allowed_channels(prior);
        }
        return Err(reason);
    }
    crate::utils::log::log_mcp_debug(server_name, "Channel notifications registered");
    set_channel_message_handler(connected);
    Ok(())
}

/// Maps to: CC `print.ts:4786-4835` `reregisterChannelHandlerAfterReconnect`:
/// in a build with channels (`:4789`), a connected server the gate registers
/// gets the channel handler again — its client may be new after a reconnect
/// or a toggle, or the server connected late (`:1995-2002`).
fn reregister_channel_handler_after_reconnect(
    connection: &crate::services::mcp::types::McpServerConnection,
) {
    if channels_built() {
        reregister_channel_handler(connection, channel_gate_context);
    }
}

/// CC `reregisterChannelHandlerAfterReconnect` past its build gate
/// (`:4790-4834`), on the gate inputs `gate_context` reads. Those are read
/// only for a connected server that declares the capability, as CC's gate
/// reads nothing past a missing one — this runs for every client before
/// every command. The plugin id CC looks up is analytics only.
fn reregister_channel_handler(
    connection: &crate::services::mcp::types::McpServerConnection,
    gate_context: impl FnOnce() -> crate::services::mcp::channel_notification::ChannelRuntimeGateContext,
) {
    let Some(connected) = connection.as_connected() else {
        return;
    };
    if !declares_channel_capability(connected) {
        return;
    }
    if !matches!(
        gate_channel_connection(connected, &gate_context()),
        crate::services::mcp::channel_notification::ChannelGateResult::Register
    ) {
        return;
    }
    crate::utils::log::log_mcp_debug(
        &connected.name,
        "Channel notifications re-registered after reconnect",
    );
    set_channel_message_handler(connected);
}

/// Maps to: CC `print.ts:1255-1385` `registerElicitationHandlers(clients)`.
/// On each connected, non-SDK client it has not registered yet, it installs a
/// request handler — the elicitation hooks first; when none answers, the SDK
/// consumer through `handleElicitation` (≙ `structuredIO.handleElicitation`
/// with `extra.signal`); then the result hooks — and a completion handler
/// that runs the notification hooks and emits `system/elicitation_complete`.
/// Print never goes through `onConnectionAttempt`, so these are the only
/// elicitation handlers its connections get.
fn register_elicitation_handlers(
    clients: &[crate::services::mcp::types::McpServerConnection],
    registered: &ElicitationRegistered,
    handle_elicitation: &crate::tool::HandleElicitationCallback,
    output: &SharedHeadlessOutput,
) {
    use crate::services::mcp::elicitation_handler::{
        ELICITATION_COMPLETE_NOTIFICATION_METHOD, ElicitationAction, ElicitationRequestParams,
        ElicitationResult, elicitation_complete_notification_message, elicitation_request_json,
        elicitation_result_json, get_elicitation_mode, rmcp_elicitation_params_to_event_params,
        run_elicitation_hooks, run_elicitation_result_hooks, spawn_elicitation_notification_hooks,
    };
    use futures::FutureExt as _;
    let mut registered = registered
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for connection in clients {
        let Some(connected) = connection.as_connected() else {
            continue;
        };
        if registered.contains(connection.name()) {
            continue;
        }
        // `:1270-1273`: SDK servers' elicitation flows through
        // SdkControlClientTransport.
        if connection.config().transport == crate::services::mcp::types::Transport::Sdk {
            continue;
        }
        let server_name = connection.name().to_string();
        {
            let (server_name, handle_elicitation) =
                (server_name.clone(), handle_elicitation.clone());
            connected
                .client
                .set_elicitation_handler(move |request, _request_id, signal| {
                    let (server_name, handle_elicitation) =
                        (server_name.clone(), handle_elicitation.clone());
                    async move {
                        crate::utils::log::log_mcp_debug(
                            &server_name,
                            &format!(
                                "Elicitation request received in print mode: {}",
                                elicitation_request_json(&request)
                            ),
                        );
                        // `:1294-1309`: the hooks run under `extra.signal`.
                        if let Some(hook_response) =
                            run_elicitation_hooks(&server_name, &request, &signal).await
                        {
                            crate::utils::log::log_mcp_debug(
                                &server_name,
                                &format!(
                                    "Elicitation resolved by hook: {}",
                                    elicitation_result_json(&hook_response)
                                ),
                            );
                            return hook_response;
                        }
                        let params = rmcp_elicitation_params_to_event_params(&request);
                        let mode = get_elicitation_mode(&params);
                        let elicitation_id = match &params {
                            ElicitationRequestParams::Url { elicitation_id, .. } => {
                                elicitation_id.clone()
                            }
                            ElicitationRequestParams::Form { .. } => None,
                        };
                        // `:1330-1338`: `extra.signal` goes on with the
                        // request; its cancellation aborts the control
                        // request, and a request cancelled already (during
                        // the hooks) sends nothing (`structuredIO.ts:483-485`).
                        let raw_result = match handle_elicitation.get() {
                            Some(handler) => {
                                handler(server_name.clone(), params, signal.clone()).await
                            }
                            // Print always passes `handleElicitation`.
                            None => ElicitationResult::new(ElicitationAction::Cancel),
                        };
                        // `:1340-1346`.
                        run_elicitation_result_hooks(
                            &server_name,
                            raw_result,
                            &signal,
                            Some(mode),
                            elicitation_id.as_deref(),
                        )
                        .await
                    }
                    .boxed()
                });
        }
        // `:1355-1380`.
        let (completion_server_name, output) = (server_name.clone(), output.clone());
        connected.client.set_notification_handler(
            ELICITATION_COMPLETE_NOTIFICATION_METHOD,
            move |params| {
                if let Some(elicitation_id) = params
                    .as_ref()
                    .and_then(|params| params.get("elicitationId"))
                    .and_then(serde_json::Value::as_str)
                {
                    crate::utils::log::log_mcp_debug(
                        &completion_server_name,
                        &format!("Elicitation completion notification: {elicitation_id}"),
                    );
                    spawn_elicitation_notification_hooks(
                        elicitation_complete_notification_message(
                            &completion_server_name,
                            elicitation_id,
                        ),
                        "elicitation_complete",
                    );
                    write_output(
                        &output,
                        serde_json::json!({
                            "type": "system",
                            "subtype": "elicitation_complete",
                            "mcp_server_name": completion_server_name,
                            "elicitation_id": elicitation_id,
                            "uuid": uuid::Uuid::new_v4().to_string(),
                            "session_id": crate::bootstrap::state::get_session_id(),
                        }),
                    );
                }
                futures::future::ready(()).boxed()
            },
        );
        registered.insert(server_name);
    }
}

/// Maps to: CC `print.ts:428-434` `joinPromptValues`, over the commands that
/// carry the values: one value stays as it is, strings join with newlines,
/// and otherwise every value becomes blocks (`toBlocks`, `:419-421`: a string
/// is one text block) and the blocks concatenate. The text beside them is the
/// values' text joined with newlines either way; the ask takes the whole
/// value.
fn join_prompt_values(
    commands: &[crate::utils::message_queue_manager::QueuedCommand],
) -> (String, Option<Vec<serde_json::Value>>) {
    if let [command] = commands {
        return (command.value.clone(), command.value_blocks.clone());
    }
    let text = commands
        .iter()
        .map(|command| command.value.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if commands
        .iter()
        .all(|command| command.value_blocks.is_none())
    {
        return (text, None);
    }
    let blocks = commands
        .iter()
        .flat_map(|command| {
            command
                .value_blocks
                .clone()
                .unwrap_or_else(|| vec![serde_json::json!({"type": "text", "text": command.value})])
        })
        .collect();
    (text, Some(blocks))
}

/// Maps to: CC `print.ts:436-455` `canBatchWith`: only a prompt joins the
/// head's ask, and only with the head's `workload` (so the combined turn is
/// attributed correctly) and `isMeta` (so a hidden tick cannot merge into a
/// user prompt and lose its marking).
fn can_batch_with(
    head: &crate::utils::message_queue_manager::QueuedCommand,
    next: Option<&crate::utils::message_queue_manager::QueuedCommand>,
) -> bool {
    next.is_some_and(|next| {
        next.mode == "prompt" && next.workload == head.workload && next.is_meta == head.is_meta
    })
}

/// CC `isMainThread` in `run()` (`print.ts:1924`): commands no agent is
/// addressed by. A subagent's notifications are its own query's to drain.
fn is_main_thread(command: &crate::utils::message_queue_manager::QueuedCommand) -> bool {
    command.agent_id.is_none()
}

/// Maps to: CC `print.ts:2015-2092`: the SDK event a task notification
/// becomes before the model sees it — only a terminal one, which carries a
/// `<status>`; a status outside the four is `completed`, and `killed` is
/// `stopped`. `usage` needs both the token and tool counts.
fn task_notification_event(notification: &str) -> Option<serde_json::Value> {
    use std::sync::LazyLock;
    fn tag(name: &str) -> regex::Regex {
        regex::Regex::new(&format!("<{name}>([^<]+)</{name}>")).expect("valid tag pattern")
    }
    static TASK_ID: LazyLock<regex::Regex> = LazyLock::new(|| tag("task-id"));
    static TOOL_USE_ID: LazyLock<regex::Regex> = LazyLock::new(|| tag("tool-use-id"));
    static OUTPUT_FILE: LazyLock<regex::Regex> = LazyLock::new(|| tag("output-file"));
    static STATUS: LazyLock<regex::Regex> = LazyLock::new(|| tag("status"));
    static SUMMARY: LazyLock<regex::Regex> = LazyLock::new(|| tag("summary"));
    static USAGE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"<usage>([\s\S]*?)</usage>").expect("valid pattern"));
    // JS `\d` is ASCII; Rust's is any Unicode digit.
    fn count(name: &str) -> regex::Regex {
        regex::Regex::new(&format!(r"<{name}>([0-9]+)</{name}>")).expect("valid count pattern")
    }
    static TOTAL_TOKENS: LazyLock<regex::Regex> = LazyLock::new(|| count("total_tokens"));
    static TOOL_USES: LazyLock<regex::Regex> = LazyLock::new(|| count("tool_uses"));
    static DURATION_MS: LazyLock<regex::Regex> = LazyLock::new(|| count("duration_ms"));
    let capture = |pattern: &regex::Regex, text: &str| {
        pattern
            .captures(text)
            .and_then(|captures| captures.get(1))
            .map(|matched| matched.as_str().to_string())
    };
    let raw_status = capture(&STATUS, notification)?;
    let status = match raw_status.as_str() {
        "killed" => "stopped",
        status @ ("completed" | "failed" | "stopped") => status,
        _ => "completed",
    };
    let usage_content = capture(&USAGE, notification).unwrap_or_default();
    let number = |digits: String| {
        crate::utils::zod::js_number_to_json(crate::utils::string_utils::js_parse_int(
            &digits, None,
        ))
    };
    let mut event = serde_json::Map::new();
    event.insert("type".into(), "system".into());
    event.insert("subtype".into(), "task_notification".into());
    event.insert(
        "task_id".into(),
        capture(&TASK_ID, notification).unwrap_or_default().into(),
    );
    if let Some(tool_use_id) = capture(&TOOL_USE_ID, notification) {
        event.insert("tool_use_id".into(), tool_use_id.into());
    }
    event.insert("status".into(), status.into());
    event.insert(
        "output_file".into(),
        capture(&OUTPUT_FILE, notification)
            .unwrap_or_default()
            .into(),
    );
    event.insert(
        "summary".into(),
        capture(&SUMMARY, notification).unwrap_or_default().into(),
    );
    if let (Some(total_tokens), Some(tool_uses)) = (
        capture(&TOTAL_TOKENS, &usage_content),
        capture(&TOOL_USES, &usage_content),
    ) {
        event.insert(
            "usage".into(),
            serde_json::json!({
                "total_tokens": number(total_tokens),
                "tool_uses": number(tool_uses),
                "duration_ms": capture(&DURATION_MS, &usage_content).map_or(0.into(), number),
            }),
        );
    }
    event.insert(
        "session_id".into(),
        crate::bootstrap::state::get_session_id().into(),
    );
    event.insert("uuid".into(), uuid::Uuid::new_v4().to_string().into());
    Some(event.into())
}

/// The result the running ask yielded, which `run()` writes or holds back
/// once the ask returns.
type TurnResult = std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>;

/// Maps to: CC `print.ts:379-391` `SHUTDOWN_TEAM_PROMPT`.
const SHUTDOWN_TEAM_PROMPT: &str = "<system-reminder>
You are running in non-interactive mode and cannot return a response to the user until your team is shut down.

You MUST shut down your team before preparing your final response:
1. Use requestShutdown to ask each team member to shut down gracefully
2. Wait for shutdown approvals
3. Use the cleanup operation to clean up the team
4. Only then provide your final response to the user

The user cannot receive your response until the team is completely shut down.
</system-reminder>

Shut down your team and prepare your final response for the user.";

/// How the team lead's inbox poll (`print.ts:2496-2635`) left off.
enum TeamLeadPoll {
    /// No teammate is active, or this session does not lead a team.
    NoActiveTeammates,
    /// A command was queued: CC's `void run(); return`, or a user line its
    /// stdin loop took meanwhile.
    Queued,
    /// The input closed while the poll waited: CC's stdin loop, with no
    /// `run()` running, ends the session (`:4124-4139`).
    InputClosed,
}

/// CC `heldBackResult` (`print.ts:1019`): the result held while a background
/// agent runs. Shared, because a prompt suggestion's generation reads it when
/// it ends (`:2318-2326`). Lock it before [`SharedSuggestionState`] when
/// holding both.
type HeldBackResult = std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>;

/// CC `suggestionState` (`print.ts:1082-1107`), for SDK prompt suggestions.
/// `lastEmitted` and `pendingLastEmittedEntry` only feed
/// `logSuggestionOutcome`, an analytics event, and are not carried.
#[derive(Default)]
struct SuggestionState {
    abort_controller: Option<crate::tool::AbortController>,
    /// CC `inflightPromise`: the generation still running, if any.
    inflight: Option<tokio::task::JoinHandle<()>>,
    /// A suggestion that ended while a result was held, written after it.
    pending_suggestion: Option<serde_json::Value>,
}

/// Shared by `run()`, the generation it starts, and the stdin reader, which
/// aborts on an interrupt or end_session as it arrives.
type SharedSuggestionState = std::sync::Arc<std::sync::Mutex<SuggestionState>>;

/// The engine's sink in print: CC's `for await` over `ask()` (`print.ts:
/// 2147-2245`). A message goes to the output as it is yielded, after the SDK
/// events queued so far (`:2238-2243`), so background progress streams in
/// real time; the result waits in `turn_result`, because CC decides there
/// whether to hold it back (`:2216-2236`). The result is the last thing an
/// ask yields (`query_engine.rs` `run_query`), and nothing is awaited between
/// it and the ask returning, so deciding after the return reads the same task
/// state. A `system/status` message is `setSDKStatus` (`:2201-2209`), which
/// writes to the output directly rather than through the `for await`, so it
/// drains nothing.
fn headless_engine_sink(
    output: SharedHeadlessOutput,
    turn_result: TurnResult,
) -> crate::query_engine::QueryEngineOutputSink {
    QueryEngine::output_sink(move |message| {
        let message_type = message.get("type").and_then(serde_json::Value::as_str);
        if message_type == Some("result") {
            *turn_result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(message);
            return;
        }
        let is_sdk_status = message_type == Some("system")
            && message.get("subtype").and_then(serde_json::Value::as_str) == Some("status");
        if !is_sdk_status {
            write_sdk_events(&output);
        }
        write_output(&output, message);
    })
}

/// CC's `for (const event of drainSdkEvents()) output.enqueue(event)`.
fn write_sdk_events(output: &SharedHeadlessOutput) {
    for event in crate::utils::sdk_event_queue::drain_sdk_events() {
        write_output(output, event);
    }
}

/// An orphaned answer waiting for `findUnresolvedToolUse`
/// ([`HeadlessInput::take_orphaned_permission`]).
struct OrphanLookup {
    tool_use_id: String,
    permission_result: serde_json::Value,
    transcript_entry: tokio::task::JoinHandle<Option<serde_json::Value>>,
}

/// What CC's stdin loop keeps beside the engine (`print.ts:2813-2815`,
/// `:393-413`, `inputClosed`): the inputs, and what taking a user line needs.
struct HeadlessInput {
    rx: async_channel::Receiver<Result<StructuredInput, String>>,
    /// An input that needs the engine, read while an ask held it; it and
    /// everything after it wait for the ask to return.
    held: Option<Result<StructuredInput, String>>,
    /// CC `inputClosed`: the input ended, or `end_session` ended the loop.
    /// Set through [`Self::close`].
    closed: bool,
    /// Closed with the input: the cron scheduler reads it for `inputClosed`
    /// and stops on it (`print.ts:4124-4125`).
    closed_signal: async_channel::Sender<()>,
    initialized: bool,
    received_user_uuids: ReceivedMessageUuids,
    /// CC `handledOrphanedToolUseIds` (`print.ts:2766`): the tool uses an
    /// orphaned permission was queued for, so a repeated delivery runs none
    /// twice.
    handled_orphaned_tool_use_ids: std::collections::HashSet<String>,
    /// An orphaned answer whose transcript lookup is under way. CC awaits it
    /// in the stdin loop before the next line (`structuredIO.ts:395-397`);
    /// here it is kept, so a wait dropped before it ends (an ask's
    /// `take_without_engine` losing its `select!`) leaves it for the next
    /// read to finish, in order.
    orphan_lookup: Option<OrphanLookup>,
    engine_control: crate::query_engine::QueryEngineControl,
    output: SharedHeadlessOutput,
    replay_user_messages: bool,
}

impl HeadlessInput {
    /// CC `inputClosed = true; cronScheduler?.stop()` (`print.ts:4124-4125`).
    fn close(&mut self) {
        self.closed = true;
        self.closed_signal.close();
    }

    /// The next input: the one waiting first, then the next line; `None` once
    /// the input has closed.
    async fn next(&mut self) -> Option<Result<StructuredInput, String>> {
        if let Some(input) = self.held.take() {
            return Some(input);
        }
        if self.closed {
            return None;
        }
        match self.rx.recv().await {
            Ok(input) => Some(input),
            Err(_) => {
                self.close();
                None
            }
        }
    }

    /// The next input that has already arrived.
    fn try_next(&mut self) -> Option<Result<StructuredInput, String>> {
        if let Some(input) = self.held.take() {
            return Some(input);
        }
        if self.closed {
            return None;
        }
        match self.rx.try_recv() {
            Ok(input) => Some(input),
            Err(async_channel::TryRecvError::Empty) => None,
            Err(async_channel::TryRecvError::Closed) => {
                self.close();
                None
            }
        }
    }

    /// CC's stdin loop while an ask holds the engine: a user line is taken
    /// as it arrives, so a turn in progress can pick it up as a queued
    /// command (`query.ts:1566-1578`), and a `cancel_async_message` is
    /// handled as it arrives (`print.ts:3011-3016`), so it takes its command
    /// out unless the turn's attachment pass already has — in line order,
    /// after the lines read before it, which is why the reader thread does
    /// not handle it. CC's pass only peeks, and removes what it used once
    /// its attachments are made (`query.ts:1569-1578`, `:1630-1643`); this
    /// port's takes them at the snapshot (`query.rs`
    /// `drain_queued_commands_snapshot`), so a cancel that arrives inside
    /// the pass finds nothing here where CC's answers true. The first
    /// input that needs the engine waits, and everything after it with it,
    /// until the ask returns — CC handles control requests while `run()`
    /// asks (`qe4h-census-2026-11-09.md:91`). A line the port could not read
    /// waits too: its error result is a `result`, which must not land inside
    /// the turn, and CC has no such line (`structuredIO.ts:457-462` exits).
    /// Each call takes at most one input; with one waiting, or the input
    /// closed, it never completes.
    async fn take_without_engine(&mut self) {
        // A lookup an earlier call left running ends first.
        if self.orphan_lookup.is_some() {
            self.finish_orphaned_permission().await;
            return;
        }
        if self.held.is_some() || self.closed {
            return std::future::pending().await;
        }
        match self.rx.recv().await {
            Err(_) => self.close(),
            Ok(Ok(StructuredInput::User(user))) => {
                self.take_user(user);
            }
            // CC handles it as the line is read (`structuredIO.ts:395-397`).
            Ok(Ok(StructuredInput::OrphanedPermission(response))) => {
                self.take_orphaned_permission(response).await;
            }
            // Its lifecycle closed as it was read (`take_on_arrival`).
            Ok(Ok(StructuredInput::Control(control, _)))
                if control
                    .request
                    .get("subtype")
                    .and_then(serde_json::Value::as_str)
                    == Some("cancel_async_message") =>
            {
                cancel_async_message(&control);
            }
            Ok(input) => self.held = Some(input),
        }
    }

    /// Maps to: CC `print.ts:5241-5302` `handleOrphanedPermissionResponse`:
    /// a successful answer naming a tool use (`toolUseID`, a non-empty
    /// string) that no orphaned permission was queued for yet, and that the
    /// transcript holds unresolved (`findUnresolvedToolUse`), is queued as an
    /// `orphaned-permission` command whose value is `[]` and which carries
    /// the answer and the assistant message. `true` when it was queued — CC's
    /// `onEnqueued`, `void run()` (`:2772-2776`). The lookup is kept until it
    /// ends ([`Self::finish_orphaned_permission`]).
    async fn take_orphaned_permission(&mut self, response: ControlResponseInput) -> bool {
        self.start_orphaned_permission(response);
        self.finish_orphaned_permission().await
    }

    /// The checks before the transcript lookup, and the lookup started.
    fn start_orphaned_permission(&mut self, response: ControlResponseInput) {
        if response.subtype != "success" {
            return;
        }
        let Some(permission_result) = response.response else {
            return;
        };
        let Some(tool_use_id) = permission_result
            .get("toolUseID")
            .and_then(serde_json::Value::as_str)
            .filter(|tool_use_id| !tool_use_id.is_empty())
            .map(str::to_string)
        else {
            return;
        };
        crate::utils::debug::log_for_debugging(&format!(
            "handleOrphanedPermissionResponse: received orphaned control_response for toolUseID={tool_use_id} request_id={}",
            response.request_id
        ));
        // A repeated delivery would run the tool twice (`:5267-5278`).
        if self.handled_orphaned_tool_use_ids.contains(&tool_use_id) {
            crate::utils::debug::log_for_debugging(&format!(
                "handleOrphanedPermissionResponse: skipping duplicate orphaned permission for toolUseID={tool_use_id} (already handled)"
            ));
            return;
        }
        let lookup = tool_use_id.clone();
        self.orphan_lookup = Some(OrphanLookup {
            tool_use_id,
            permission_result,
            transcript_entry: tokio::task::spawn_blocking(move || {
                crate::utils::session_storage::find_unresolved_tool_use(&lookup)
            }),
        });
    }

    /// The lookup [`Self::start_orphaned_permission`] started, ended: the
    /// answer is queued when the transcript holds its tool use unresolved.
    /// `true` when it was. The handle is awaited in place, so a wait that is
    /// dropped leaves the lookup for the next call.
    async fn finish_orphaned_permission(&mut self) -> bool {
        let Some(lookup) = self.orphan_lookup.as_mut() else {
            return false;
        };
        let assistant_message = (&mut lookup.transcript_entry).await.ok().flatten();
        let OrphanLookup {
            tool_use_id,
            permission_result,
            ..
        } = self.orphan_lookup.take().expect("the lookup awaited above");
        let Some(assistant_message) = assistant_message else {
            crate::utils::debug::log_for_debugging(&format!(
                "handleOrphanedPermissionResponse: no unresolved tool_use found for toolUseID={tool_use_id} (already resolved in transcript)"
            ));
            return false;
        };
        crate::utils::debug::log_for_debugging(&format!(
            "handleOrphanedPermissionResponse: enqueuing orphaned permission for toolUseID={tool_use_id} messageID={}",
            assistant_message
                .pointer("/message/id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("undefined")
        ));
        self.handled_orphaned_tool_use_ids.insert(tool_use_id);
        crate::utils::message_queue_manager::enqueue(
            crate::utils::message_queue_manager::QueuedCommand {
                value_blocks: Some(Vec::new()),
                orphaned_permission: Some(
                    crate::utils::message_queue_manager::OrphanedPermission {
                        permission_result,
                        assistant_message,
                    },
                ),
                ..crate::utils::message_queue_manager::QueuedCommand::new(
                    String::new(),
                    "orphaned-permission",
                )
            },
        );
        true
    }

    /// Maps to: CC `print.ts:4059-4122`, a user line: it initializes, a
    /// duplicate is acknowledged instead of run, and the rest is queued as a
    /// prompt. `true` when a command was queued — CC's `void run()`.
    fn take_user(&mut self, user: UserInput) -> bool {
        // No message and an empty prompt is the empty line, CC's `undefined`
        // (`structuredIO.ts:336-339`). The same test as the reader's count, so
        // a line it counted is always taken: a line with top-level `content`
        // has no `message` either.
        if user.message.is_null() && user.is_empty_prompt() {
            return false;
        }
        // `:4060`: any user message implicitly initializes.
        self.initialized = true;
        // The reader counted a non-empty prompt.
        if !user.is_empty_prompt() {
            self.engine_control.take_queued_user();
        }
        if let Some(duplicate) =
            duplicate_user_message_uuid(user.uuid.as_deref(), &mut self.received_user_uuids)
        {
            if self.replay_user_messages {
                crate::utils::debug::log_for_debugging(&format!(
                    "Sending acknowledgment for duplicate user message: {}",
                    duplicate.uuid
                ));
                write_output(
                    &self.output,
                    duplicate_user_message_ack(
                        &user.message,
                        duplicate.uuid,
                        user.timestamp.as_ref(),
                    ),
                );
            }
            // `:4086-4093`: a duplicate the transcript holds ran, but its
            // lifecycle was never closed; one received in this session is
            // closed by its original's path.
            if duplicate.exists_in_session {
                crate::utils::command_lifecycle::notify_command_lifecycle(
                    duplicate.uuid,
                    crate::utils::command_lifecycle::CommandLifecycleState::Completed,
                );
            }
            return false;
        }
        // The port does not run an empty prompt; CC enqueues it.
        if user.is_empty_prompt() {
            return false;
        }
        // `:4102-4109`. `resolveAndPrepend` adds the web composer's
        // `file_attachments`, which no input here carries.
        crate::utils::message_queue_manager::enqueue(
            crate::utils::message_queue_manager::QueuedCommand {
                value_blocks: user.blocks,
                uuid: user.uuid,
                priority: user.priority,
                ..crate::utils::message_queue_manager::QueuedCommand::new(user.text, "prompt")
            },
        );
        true
    }
}

/// CC `runHeadlessStreaming`'s session (`print.ts:1010-1260`, `:1746-1863`):
/// what its stdin loop and `run()` share. Both run on this one task: the
/// loop is [`Self::read_input`], and `run()` takes the inputs that arrive
/// while it awaits — during an ask ([`HeadlessInput::take_without_engine`]),
/// before each dequeue and while it waits for background tasks.
struct HeadlessStreaming {
    engine: QueryEngine,
    engine_control: crate::query_engine::QueryEngineControl,
    output: SharedHeadlessOutput,
    sdk_control: SdkControlBridge,
    handle_elicitation: crate::tool::HandleElicitationCallback,
    /// CC `elicitationRegistered` (`print.ts:1254`).
    elicitation_registered: ElicitationRegistered,
    /// CC `claudeOAuth` (`print.ts:2802`).
    claude_oauth: ClaudeOAuthSlot,
    turn_result: TurnResult,
    held_back_result: HeldBackResult,
    /// CC `options.promptSuggestions` (`print.ts:1005`), which only the
    /// initialize request sets (`:4376-4377`).
    prompt_suggestions: bool,
    /// CC `shutdownPromptInjected` (`print.ts:1018`).
    shutdown_prompt_injected: bool,
    /// CC `options.workload` (`print.ts:1006`), `--workload`: the tag of
    /// every ask whose command carries none (`:2146`).
    workload: Option<String>,
    suggestion: SharedSuggestionState,
    input: HeadlessInput,
    /// CC's `subscribeToCommandQueue` for `'now'` commands (`:1858-1863`).
    queue_changes: async_channel::Receiver<()>,
    /// CC `running` (`print.ts:1010`), which the idle timer reads.
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// CC `idleTimeout = createIdleTimeoutManager(() => !running)`
    /// (`:1747`).
    idle_timeout: crate::utils::idle_timeout::IdleTimeoutManager,
    /// The input's close, as the cron scheduler sees it
    /// ([`HeadlessInput::closed_signal`]).
    input_closed: async_channel::Receiver<()>,
    /// The cron scheduler's `void run()` (`print.ts:2727`): a fire wakes the
    /// session where CC's `running` is false — waiting for input or polling
    /// the team lead's inbox.
    cron_fires: (async_channel::Sender<()>, async_channel::Receiver<()>),
    /// The cron scheduler's ticks in place of its 1 s interval, for a test
    /// to drive.
    cron_ticks: Option<async_channel::Receiver<()>>,
}

impl HeadlessStreaming {
    fn new(
        engine: QueryEngine,
        output: SharedHeadlessOutput,
        sdk_control: SdkControlBridge,
        handle_elicitation: crate::tool::HandleElicitationCallback,
        turn_result: TurnResult,
        suggestion: SharedSuggestionState,
        rx: async_channel::Receiver<Result<StructuredInput, String>>,
        replay_user_messages: bool,
        workload: Option<String>,
    ) -> Self {
        let engine_control = engine.control_handle();
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let idle_timeout = crate::utils::idle_timeout::create_idle_timeout_manager({
            let running = running.clone();
            move || !running.load(std::sync::atomic::Ordering::SeqCst)
        });
        let (closed_signal, input_closed) = async_channel::bounded(1);
        Self {
            running,
            idle_timeout,
            input_closed,
            cron_fires: async_channel::unbounded(),
            cron_ticks: None,
            input: HeadlessInput {
                rx,
                held: None,
                closed: false,
                closed_signal,
                initialized: false,
                received_user_uuids: ReceivedMessageUuids::default(),
                handled_orphaned_tool_use_ids: std::collections::HashSet::new(),
                orphan_lookup: None,
                engine_control: engine_control.clone(),
                output: output.clone(),
                replay_user_messages,
            },
            engine,
            engine_control,
            output,
            sdk_control,
            handle_elicitation,
            elicitation_registered: ElicitationRegistered::default(),
            claude_oauth: ClaudeOAuthSlot::default(),
            turn_result,
            held_back_result: HeldBackResult::default(),
            prompt_suggestions: false,
            shutdown_prompt_injected: false,
            workload,
            suggestion,
            queue_changes: crate::utils::message_queue_manager::subscribe_to_command_queue(),
        }
    }

    /// Maps to: CC `print.ts:2813-4124`, the stdin loop: each input is
    /// handled as it arrives, and one that queues a command starts `run()`,
    /// which takes what arrives while it runs. A scheduled task's fire
    /// starts `run()` too. It returns when the input closes (`inputClosed`,
    /// `:4124`) and `run()` is not running; `Err` is `run()`'s catch.
    async fn read_input(&mut self) -> Result<(), String> {
        // `:2695-2734`: the cron scheduler starts before the stdin loop.
        let cron = self.start_cron_scheduler();
        loop {
            let queued = tokio::select! {
                // A fire first: in CC its `void run()` (`:2727`) started
                // the run as it fired, before any input that comes after —
                // the input closing included, which would leave the fired
                // task's prompt queued and never asked. A wake for a command
                // a `run()` already took finds the queue empty.
                biased;
                Ok(()) = self.cron_fires.1.recv() => {
                    crate::utils::message_queue_manager::peek(is_main_thread).is_some()
                }
                input = self.input.next() => match input {
                    Some(input) => self.handle_input(input).await,
                    None => break,
                },
            };
            if queued && let Err(error) = self.run().await {
                // `:2450`, in the catch.
                if let Some(abort) = self
                    .suggestion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .abort_controller
                    .as_ref()
                {
                    abort.abort();
                }
                if let Some(cron) = cron {
                    cron.abort();
                }
                return Err(error);
            }
        }
        // `:4126-4138` and `run()`'s own close (`:2667-2674`): a suggestion
        // still being generated gets up to 5 s to go out, then is aborted;
        // the hooks still running are settled before the output closes.
        let inflight = self
            .suggestion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .inflight
            .take();
        if let Some(inflight) = inflight {
            tokio::select! {
                _ = inflight => {}
                () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
            }
        }
        if let Some(abort) = self
            .suggestion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .abort_controller
            .take()
        {
            abort.abort();
        }
        crate::utils::hooks::async_hook_registry::finalize_pending_async_hooks().await;
        Ok(())
    }

    /// Maps to: CC `print.ts:2695-2734`: in a session with cron enabled
    /// (`feature('AGENT_TRIGGERS')`, on in this port as for the cron tools
    /// and the REPL scheduler, and `isKairosCronEnabled()`), the scheduler
    /// runs from `scheduled_tasks.json` and the session's cron tasks. A
    /// fire, while the input is open, queues [`scheduled_task_command`] and
    /// starts `run()`; the scheduler is busy (`isLoading`) while `run()` runs
    /// or once the input has closed, and stops when it closes. Its task is on
    /// this runtime and, like CC's unref'd timers, keeps nothing alive; CC's
    /// timers run outside every async-context scope, so nothing is carried
    /// into it (PORTING A5).
    fn start_cron_scheduler(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        if !crate::tools::schedule_cron_tool::prompt::is_kairos_cron_enabled() {
            return None;
        }
        // `:2710-2728` `onFire`.
        let on_fire: std::sync::Arc<dyn Fn(&str) + Send + Sync> = std::sync::Arc::new({
            let (input_closed, fires) = (self.input_closed.clone(), self.cron_fires.0.clone());
            move |prompt: &str| {
                if input_closed.is_closed() {
                    return;
                }
                crate::utils::message_queue_manager::enqueue(scheduled_task_command(prompt));
                let _ = fires.try_send(());
            }
        });
        Some(tokio::spawn(drive_print_cron_scheduler(
            on_fire,
            self.running.clone(),
            self.input_closed.clone(),
            self.cron_ticks.take(),
        )))
    }

    /// CC's stdin loop body (`print.ts:2816-4123`) for one input, with the
    /// engine free. `true` when it queued a command.
    async fn handle_input(&mut self, input: Result<StructuredInput, String>) -> bool {
        match input {
            Ok(StructuredInput::User(user)) => self.input.take_user(user),
            Ok(StructuredInput::OrphanedPermission(response)) => {
                self.input.take_orphaned_permission(response).await
            }
            // An assistant or system line closed its lifecycle on arrival
            // ([`take_on_arrival`]).
            Ok(StructuredInput::History(message, raw)) => {
                // `:4041-4050`: an assistant line is echoed as it was sent
                // ("so CCR displays them"); a system one is not.
                if matches!(message, Message::Assistant(_)) && self.input.replay_user_messages {
                    write_output(&self.output, raw.clone());
                }
                self.engine.push_history(message);
                false
            }
            // Its lifecycle closed on arrival ([`take_on_arrival`]).
            Ok(StructuredInput::Control(control, _)) => {
                let (registered, handle_elicitation, output) = (
                    &self.elicitation_registered,
                    &self.handle_elicitation,
                    &self.output,
                );
                let register_elicitation =
                    |clients: &[crate::services::mcp::types::McpServerConnection]| {
                        register_elicitation_handlers(
                            clients,
                            registered,
                            handle_elicitation,
                            output,
                        );
                    };
                let initialize = control
                    .request
                    .get("subtype")
                    .and_then(serde_json::Value::as_str)
                    == Some("initialize");
                // `end_session` (`:2850-2862`) leaves the loop, which is
                // the input closing.
                if handle_control_request(
                    control,
                    &mut self.input.initialized,
                    &mut self.prompt_suggestions,
                    &mut self.engine,
                    &self.sdk_control,
                    registered,
                    &register_elicitation,
                    &self.claude_oauth,
                )
                .await
                {
                    self.input.close();
                }
                // `:2911-2916`: a command queued before initialize — an
                // interrupted turn resumed — runs once it is set up.
                initialize && crate::utils::message_queue_manager::has_commands_in_queue()
            }
            Ok(
                StructuredInput::ControlResponse(..)
                | StructuredInput::ControlCancel(_)
                | StructuredInput::KeepAlive
                | StructuredInput::EnvironmentUpdate(_)
                | StructuredInput::UnmappedSystem(_),
            ) => false,
            // The port's own arm (see `StreamInputError::Reported`): an error
            // result shaped like the catch's, and reading continues.
            Err(error) => {
                write_output(&self.output, ask_error_result(&error));
                false
            }
        }
    }

    /// Everything the stdin loop has read and not handled yet. CC handles
    /// each input as it arrives, so by the time `run()` dequeues the next
    /// command they are all in effect.
    async fn handle_ready_inputs(&mut self) {
        // A lookup an ask's stdin loop left running ends before the inputs
        // read after it.
        self.input.finish_orphaned_permission().await;
        while let Some(input) = self.input.try_next() {
            self.handle_input(input).await;
        }
    }

    /// Maps to: CC `print.ts:1865-2495` `run()`, from the drain to the
    /// re-check of the queue. Its `running` mutex is this loop's structure:
    /// nothing calls it while it runs. `Err` is its catch (`:2424-2452`).
    /// Each pass of the outer loop is one CC `run()`: the re-check's `void
    /// run()` enters again.
    async fn run(&mut self) -> Result<(), String> {
        loop {
            // `:1870-1873`.
            self.running
                .store(true, std::sync::atomic::Ordering::SeqCst);
            crate::utils::session_state::notify_session_state_changed(
                crate::utils::session_state::SessionState::Running,
                None,
            );
            self.idle_timeout.stop();
            // `:2368-2406`: drain, then wait while background tasks run.
            loop {
                // `:2372-2376`: progress goes out before the notification a
                // finished task queued.
                write_sdk_events(&self.output);
                self.drain_command_queue().await?;
                // `:2381-2405`: teammates live for the whole session, so
                // they are not waited for (gh-30008).
                let has_running_bg = self.engine.app_store().is_some_and(|store| {
                    let state = store.get();
                    crate::utils::task::framework::get_running_tasks(&state).any(|task| {
                        crate::tasks::types::is_background_task(task)
                            && task.task_type() != "in_process_teammate"
                    })
                });
                let has_main_thread_queued =
                    crate::utils::message_queue_manager::peek(is_main_thread).is_some();
                if !has_running_bg && !has_main_thread_queued {
                    break;
                }
                if !has_main_thread_queued {
                    self.wait_for_agents().await;
                }
            }
            // `:2408-2423`: the held result, then a suggestion deferred
            // behind it. The lock is held throughout, so a generation ending
            // meanwhile cannot write ahead of the result.
            {
                let mut held = self
                    .held_back_result
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(result) = held.take() {
                    write_output(&self.output, result);
                    let pending = self
                        .suggestion
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .pending_suggestion
                        .take();
                    if let Some(suggestion) = pending {
                        write_output(&self.output, suggestion);
                    }
                }
            }
            // `:2453-2473`, the `finally`: idle — after the held result, so
            // an SDK can take it as the turn's end — and what was queued
            // during the background agents' teardown goes out before the loop
            // waits for input, which may not come. `flushInternalEvents` is
            // remote IO's (`structuredIO.ts:190` is a no-op).
            if !crate::utils::graceful_shutdown::is_shutting_down() {
                crate::utils::session_state::notify_session_state_changed(
                    crate::utils::session_state::SessionState::Idle,
                    None,
                );
                write_sdk_events(&self.output);
            }
            self.running
                .store(false, std::sync::atomic::Ordering::SeqCst);
            self.idle_timeout.start();
            // `:2487-2495`: a command queued after the last dequeue runs now.
            // What has arrived since was taken by CC's stdin loop as it came.
            self.handle_ready_inputs().await;
            if crate::utils::message_queue_manager::peek(is_main_thread).is_some() {
                continue;
            }
            match self.poll_team_lead_inbox().await {
                TeamLeadPoll::Queued => continue,
                TeamLeadPoll::InputClosed => return Ok(()),
                TeamLeadPoll::NoActiveTeammates => {}
            }
            // `:2637-2668`: the input closed while this ran; a team still
            // around is told to shut down before the session ends.
            if self.input.closed && self.team_needs_shutdown().await {
                crate::utils::message_queue_manager::enqueue(
                    crate::utils::message_queue_manager::QueuedCommand {
                        uuid: Some(uuid::Uuid::new_v4().to_string()),
                        ..crate::utils::message_queue_manager::QueuedCommand::new(
                            SHUTDOWN_TEAM_PROMPT,
                            "prompt",
                        )
                    },
                );
                continue;
            }
            return Ok(());
        }
    }

    /// Maps to: CC `print.ts:2496-2635`: a session leading a team keeps
    /// reading its inbox while teammates are active — any in-process
    /// teammate running, or any teammate in the team context. Unread messages
    /// are marked read, a shutdown approval removes its teammate (team file,
    /// tasks, team context), and the messages are queued as one prompt.
    /// With none and the input closed, the shutdown prompt is queued once.
    /// Otherwise it waits 500 ms, CC's stdin loop taking what arrives
    /// meanwhile; the input closing, or an `end_session`, ends the session
    /// there (no `run()` is running).
    ///
    /// Deviation: a user line queued meanwhile, or a scheduled task's fire, is
    /// CC's second `run()`, beside which the first poll goes on; here the poll
    /// ends and the run loop takes the command, so there is one poller. CC's old poller can queue a
    /// teammate message (or the shutdown prompt) that the second run's ask
    /// picks up mid-turn as a queued command (`query.ts:1566-1578`), where
    /// Rust asks it as a turn of its own; and when its teammates leave it can
    /// reach the input-closed tail and end the output while the second run
    /// still works — a race of CC's own, not reproduced.
    async fn poll_team_lead_inbox(&mut self) -> TeamLeadPoll {
        const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
        let Some(store) = self.engine.app_store().cloned() else {
            return TeamLeadPoll::NoActiveTeammates;
        };
        let leads = store
            .get()
            .team_context
            .as_ref()
            .is_some_and(|team_context| {
                crate::utils::teammate::is_team_lead(Some(&team_context.lead_agent_id))
            });
        if !leads {
            return TeamLeadPoll::NoActiveTeammates;
        }
        let agent_name = "team-lead";
        loop {
            let refreshed = store.get();
            let active = crate::utils::teammate::has_active_in_process_teammates(&refreshed)
                || refreshed
                    .team_context
                    .as_ref()
                    .is_some_and(|team_context| !team_context.teammates.is_empty());
            if !active {
                crate::utils::debug::log_for_debugging(
                    "[print.ts] No more active teammates, stopping poll",
                );
                return TeamLeadPoll::NoActiveTeammates;
            }
            let team_name = refreshed
                .team_context
                .as_ref()
                .map(|team_context| team_context.team_name.clone());
            let unread = crate::utils::teammate_mailbox::read_unread_messages(
                agent_name,
                team_name.as_deref(),
            );
            if !unread.is_empty() {
                crate::utils::debug::log_for_debugging(&format!(
                    "[print.ts] Team-lead found {} unread messages",
                    unread.len()
                ));
                crate::utils::teammate_mailbox::mark_messages_as_read(
                    agent_name,
                    team_name.as_deref(),
                );
                // `:2545-2600`, as useInboxPoller does it; an empty team
                // name is false there (`&& teamName`).
                if let Some(team_name) = team_name.as_deref().filter(|name| !name.is_empty()) {
                    for message in &unread {
                        let Some(approval) =
                            crate::utils::teammate_mailbox::is_shutdown_approved(&message.text)
                        else {
                            continue;
                        };
                        let Some(name) = approval.get("from").and_then(serde_json::Value::as_str)
                        else {
                            continue;
                        };
                        crate::utils::debug::log_for_debugging(&format!(
                            "[print.ts] Processing shutdown_approved from {name}"
                        ));
                        let teammate_id =
                            refreshed.team_context.as_ref().and_then(|team_context| {
                                team_context
                                    .teammates
                                    .iter()
                                    .find(|(_, teammate)| teammate.name == name)
                                    .map(|(id, _)| id.clone())
                            });
                        let Some(teammate_id) = teammate_id else {
                            continue;
                        };
                        crate::utils::swarm::team_helpers::remove_teammate_from_team_file(
                            team_name,
                            Some(&teammate_id),
                            Some(name),
                        );
                        crate::utils::debug::log_for_debugging(&format!(
                            "[print.ts] Removed {name} from team file"
                        ));
                        crate::utils::tasks::unassign_teammate_tasks(
                            team_name,
                            &teammate_id,
                            name,
                            crate::utils::tasks::TeammateExitReason::Shutdown,
                        );
                        store.set_state(|prev| {
                            let Some(team_context) =
                                prev.team_context.as_ref().filter(|team_context| {
                                    team_context.teammates.contains_key(&teammate_id)
                                })
                            else {
                                return crate::state::store::UpdateDecision::Same(());
                            };
                            let mut team_context = (**team_context).clone();
                            team_context.teammates.remove(&teammate_id);
                            let mut next = (**prev).clone();
                            next.team_context = Some(std::sync::Arc::new(team_context));
                            crate::state::store::UpdateDecision::Replace {
                                next: std::sync::Arc::new(next),
                                result: (),
                            }
                        });
                    }
                }
                // `:2603-2609`.
                let formatted = unread
                    .iter()
                    .map(|message| {
                        // `m.color ? … : ''`: an empty color adds nothing.
                        let color = message
                            .color
                            .as_deref()
                            .filter(|color| !color.is_empty())
                            .map(|color| format!(" color=\"{color}\""))
                            .unwrap_or_default();
                        format!(
                            "<{tag} teammate_id=\"{}\"{color}>\n{}\n</{tag}>",
                            message.from,
                            message.text,
                            tag = crate::constants::xml::TEAMMATE_MESSAGE_TAG,
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                crate::utils::message_queue_manager::enqueue(
                    crate::utils::message_queue_manager::QueuedCommand {
                        uuid: Some(uuid::Uuid::new_v4().to_string()),
                        ..crate::utils::message_queue_manager::QueuedCommand::new(
                            formatted, "prompt",
                        )
                    },
                );
                return TeamLeadPoll::Queued;
            }
            // `:2617-2630`.
            if self.input.closed && !self.shutdown_prompt_injected {
                self.shutdown_prompt_injected = true;
                crate::utils::debug::log_for_debugging(
                    "[print.ts] Input closed with active teammates, injecting shutdown prompt",
                );
                crate::utils::message_queue_manager::enqueue(
                    crate::utils::message_queue_manager::QueuedCommand {
                        uuid: Some(uuid::Uuid::new_v4().to_string()),
                        ..crate::utils::message_queue_manager::QueuedCommand::new(
                            SHUTDOWN_TEAM_PROMPT,
                            "prompt",
                        )
                    },
                );
                return TeamLeadPoll::Queued;
            }
            // `:2632-2633`: the wait does not depend on what arrives; CC's
            // stdin loop takes it meanwhile.
            let wait = tokio::time::sleep(POLL_INTERVAL);
            tokio::pin!(wait);
            loop {
                if self.input.closed {
                    (&mut wait).await;
                    break;
                }
                tokio::select! {
                    // A scheduled task's fire first, as in `read_input`: its
                    // `void run()` (`:2727`) started as it fired.
                    biased;
                    Ok(()) = self.cron_fires.1.recv() => {
                        if crate::utils::message_queue_manager::peek(is_main_thread).is_some() {
                            return TeamLeadPoll::Queued;
                        }
                    }
                    () = &mut wait => break,
                    input = self.input.next() => match input {
                        Some(input) => {
                            if self.handle_input(input).await {
                                return TeamLeadPoll::Queued;
                            }
                            // An `end_session` ends the stdin loop, which,
                            // with no `run()` running, ends the session
                            // (`:2850-2862`, `:4124-4139`).
                            if self.input.closed {
                                return TeamLeadPoll::InputClosed;
                            }
                        }
                        None => return TeamLeadPoll::InputClosed,
                    },
                }
            }
        }
    }

    /// Maps to: CC `print.ts:2639-2657` `hasActiveSwarm`: working in-process
    /// teammates are waited for until idle, then the team still needs
    /// shutting down if its context has members or an in-process teammate
    /// still runs.
    async fn team_needs_shutdown(&self) -> bool {
        let Some(store) = self.engine.app_store().cloned() else {
            return false;
        };
        let state = store.get();
        if crate::utils::teammate::has_working_in_process_teammates(&state) {
            crate::utils::teammate::wait_for_teammates_to_become_idle(&store, &state).await;
        }
        let refreshed = store.get();
        refreshed
            .team_context
            .as_ref()
            .is_some_and(|team_context| !team_context.teammates.is_empty())
            || crate::utils::teammate::has_active_in_process_teammates(&refreshed)
    }

    /// CC's `await sleep(100)` while background tasks run (`:2399-2401`),
    /// with the stdin loop taking what arrives meanwhile.
    async fn wait_for_agents(&mut self) {
        let sleep = tokio::time::sleep(std::time::Duration::from_millis(100));
        tokio::pin!(sleep);
        loop {
            let input = tokio::select! {
                biased;
                () = &mut sleep => return,
                input = self.input.next(), if !self.input.closed || self.input.held.is_some() => input,
            };
            if let Some(input) = input {
                self.handle_input(input).await;
            }
        }
    }

    /// Maps to: CC `print.ts:1934-2366` `drainCommandQueue`: the main
    /// thread's commands in priority order, consecutive prompts merged into
    /// one ask.
    async fn drain_command_queue(&mut self) -> Result<(), String> {
        use crate::utils::message_queue_manager::{dequeue, peek};
        loop {
            self.handle_ready_inputs().await;
            let Some(head) = dequeue(is_main_thread) else {
                return Ok(());
            };
            if !matches!(
                head.mode.as_str(),
                "prompt" | "orphaned-permission" | "task-notification"
            ) {
                return Err("only prompt commands are supported in streaming mode".to_string());
            }
            // `:1946-1961`: a task notification or an orphaned permission
            // runs alone; a prompt takes the prompts that can join it.
            let mut batch = vec![head];
            if batch[0].mode == "prompt" {
                while let Some(next) =
                    peek(is_main_thread).filter(|next| can_batch_with(&batch[0], Some(next)))
                {
                    // The command peeked, even if another thread queued
                    // one ahead of it since.
                    batch.extend(dequeue(|command| {
                        is_main_thread(command) && *command == next
                    }));
                }
            }
            let mut command = batch[0].clone();
            if batch.len() > 1 {
                let (value, value_blocks) = join_prompt_values(&batch);
                command.value = value;
                command.value_blocks = value_blocks;
                command.uuid = batch
                    .iter()
                    .rev()
                    .find_map(|queued| queued.uuid.clone().filter(|uuid| !uuid.is_empty()))
                    .or(command.uuid);
            }
            // `:1964-1982`: the engine acknowledges the merged prompt under
            // its uuid; the others are acknowledged here.
            if self.input.replay_user_messages && batch.len() > 1 {
                for queued in &batch {
                    let Some(uuid) = queued.uuid.as_deref().filter(|uuid| !uuid.is_empty()) else {
                        continue;
                    };
                    if command.uuid.as_deref() != Some(uuid) {
                        write_output(
                            &self.output,
                            serde_json::json!({
                                "type": "user",
                                "message": {"role": "user", "content": queued.prompt_value()},
                                "session_id": crate::bootstrap::state::get_session_id(),
                                "parent_tool_use_id": null,
                                "uuid": uuid,
                                "isReplay": true,
                            }),
                        );
                    }
                }
            }
            // `:1984-2002`: the clients read fresh for every command, each
            // given its elicitation handlers and, when the gate registers
            // it, its channel handler (servers allowlisted by `--channels`
            // or `channel_enable`; binding again replaces).
            {
                let mcp = self.engine.mcp_state();
                register_elicitation_handlers(
                    &mcp.clients,
                    &self.elicitation_registered,
                    &self.handle_elicitation,
                    &self.output,
                );
                for client in &mcp.clients {
                    reregister_channel_handler_after_reconnect(client);
                }
            }
            // `:1962`, `:2006-2008`: every command of the batch that has a
            // uuid, an empty one included.
            let batch_uuids = batch
                .iter()
                .filter_map(|queued| queued.uuid.clone())
                .collect::<Vec<_>>();
            for uuid in &batch_uuids {
                crate::utils::command_lifecycle::notify_command_lifecycle(
                    uuid,
                    crate::utils::command_lifecycle::CommandLifecycleState::Started,
                );
            }
            // `:2010-2094`: the SDK hears of a finished background task;
            // the model then sees the notification as the prompt.
            if command.mode == "task-notification" {
                if let Some(event) = task_notification_event(&command.value) {
                    write_output(&self.output, event);
                }
            }
            // `:2104-2130`: a suggestion still being generated is aborted and
            // one deferred behind a held result dropped. The outcome of the
            // last one delivered is `logSuggestionOutcome`, analytics only.
            {
                let mut suggestion = self
                    .suggestion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(abort) = suggestion.abort_controller.take() {
                    abort.abort();
                }
                suggestion.pending_suggestion = None;
            }
            // `:2152-2154`: `prompt: cmd.value` (a string or blocks),
            // `promptUuid: cmd.uuid`, `isMeta: cmd.isMeta`.
            let replay_input = QueryEngineReplayInput {
                uuid: command.uuid.clone(),
                is_meta: command.is_meta,
            };
            // `:2141-2146`: a cron fire carries its own tag; `--workload` is
            // the rest's.
            let workload = command.workload.clone().or_else(|| self.workload.clone());
            let prompt =
                crate::utils::process_user_input::PromptValue::from_json(command.prompt_value());
            // `:2200`: `orphanedPermission: cmd.orphanedPermission`.
            let orphaned_permission = command.orphaned_permission.clone();
            self.ask(prompt, replay_input, workload, orphaned_permission)
                .await?;
            // `:2216-2236`: the events queued so far go out before the
            // result, which waits while a background agent runs.
            let result = self
                .turn_result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(result) = result {
                write_sdk_events(&self.output);
                let agent_running = self.engine.app_store().is_some_and(|store| {
                    let state = store.get();
                    crate::utils::task::framework::get_running_tasks(&state).any(|task| {
                        matches!(task.task_type(), "local_agent" | "local_workflow")
                            && crate::tasks::types::is_background_task(task)
                    })
                });
                let mut held = self
                    .held_back_result
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if agent_running {
                    *held = Some(result);
                } else {
                    *held = None;
                    write_output(&self.output, result);
                }
            }
            // `:2248-2250`; an ask that failed has left for the catch.
            for uuid in &batch_uuids {
                crate::utils::command_lifecycle::notify_command_lifecycle(
                    uuid,
                    crate::utils::command_lifecycle::CommandLifecycleState::Completed,
                );
            }
            // `:2274-2359`: what the user might type next, generated in the
            // background for an SDK that asked for it.
            if self.prompt_suggestions
                && !crate::utils::env_utils::is_env_defined_falsy(
                    crate::utils::process_env::var("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION")
                        .as_deref(),
                )
            {
                self.generate_suggestion();
            }
        }
    }

    /// Maps to: CC `print.ts:2278-2358`. The previous generation is aborted
    /// and the new one's controller kept; without saved cache-safe params
    /// nothing is generated (`sdk_no_params` is an analytics event). The
    /// generation — CC's IIFE, here a task on this runtime — reads whether a
    /// result is held when it ends: then its suggestion waits behind it,
    /// otherwise it goes out at once. An aborted one emits nothing (its
    /// `logSuggestionSuppressed` is analytics); another failure is logged.
    fn generate_suggestion(&mut self) {
        let local_abort = crate::tool::AbortController::default();
        if let Some(previous) = self
            .suggestion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .abort_controller
            .replace(local_abort.clone())
        {
            previous.abort();
        }
        let Some(cache_safe_params) = crate::utils::forked_agent::get_last_cache_safe_params()
        else {
            return;
        };
        // `mutableMessages` as the call reads them.
        let messages = self.engine.get_messages().to_vec();
        let store = self.engine.app_store().cloned();
        let (output, held_back_result, suggestion) = (
            self.output.clone(),
            self.held_back_result.clone(),
            self.suggestion.clone(),
        );
        let inflight = tokio::spawn(async move {
            // Print's `getAppState`.
            let get_app_state = move || store.as_ref().map(|store| store.get()).unwrap_or_default();
            let generated =
                crate::services::prompt_suggestion::prompt_suggestion::try_generate_suggestion(
                    local_abort.clone(),
                    &messages,
                    &get_app_state,
                    std::sync::Arc::unwrap_or_clone(cache_safe_params),
                )
                .await;
            match generated {
                Ok(Some(generated)) => {
                    // `:2318-2334`: so that a suggestion always follows its
                    // result. Both locks are held while the abort is checked
                    // and the suggestion written or deferred: the stdin
                    // reader aborts under the second one, and CC's check
                    // and write cannot be interleaved by an interrupt.
                    let held = held_back_result
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut state = suggestion
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    // `:2307`.
                    if local_abort.is_aborted() {
                        return;
                    }
                    let message = serde_json::json!({
                        "type": "prompt_suggestion",
                        "suggestion": generated.suggestion,
                        "uuid": uuid::Uuid::new_v4().to_string(),
                        "session_id": crate::bootstrap::state::get_session_id(),
                    });
                    if held.is_some() {
                        state.pending_suggestion = Some(message);
                    } else {
                        write_output(&output, message);
                    }
                }
                Ok(_) => {}
                Err(_) if local_abort.is_aborted() => {}
                Err(error) => {
                    crate::utils::log::log_error(crate::utils::log::LogError::new(
                        error.to_string(),
                    ));
                }
            }
        });
        self.suggestion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .inflight = Some(inflight);
    }

    /// One `ask()` (`print.ts:2133-2246`) inside its workload scope
    /// (`runWithWorkload`, `:2146`), while the stdin loop takes the user lines
    /// that arrive, and a `'now'` command queued meanwhile aborts it
    /// (`:1858-1863`). Only the ask is in the scope: the stdin loop is not.
    async fn ask(
        &mut self,
        prompt: crate::utils::process_user_input::PromptValue,
        replay_input: QueryEngineReplayInput,
        workload: Option<String>,
        orphaned_permission: Option<crate::utils::message_queue_manager::OrphanedPermission>,
    ) -> Result<(), String> {
        /// CC's queue subscription (`print.ts:1858-1863`). It runs inside
        /// the `enqueue` that changed the queue, so a `'now'` line aborts the
        /// turn before the turn can take it as an attachment: the loop checks
        /// right after taking a line, in the same poll, and on every change
        /// another producer makes.
        fn abort_for_now_command(control: &crate::query_engine::QueryEngineControl) {
            use crate::utils::message_queue_manager::{
                QueuePriority, get_commands_by_max_priority,
            };
            if !get_commands_by_max_priority(QueuePriority::Now).is_empty() {
                control.abort_with_reason("interrupt");
            }
        }
        // Only a change while this ask runs can abort it.
        while self.queue_changes.try_recv().is_ok() {}
        let Self {
            engine,
            engine_control,
            input,
            queue_changes,
            ..
        } = self;
        let ask = crate::utils::workload_context::run_with_workload(workload, || {
            crate::query_engine::ask(engine, prompt, Some(replay_input), orphaned_permission)
        });
        tokio::pin!(ask);
        loop {
            tokio::select! {
                biased;
                result = &mut ask => return result,
                () = input.take_without_engine() => abort_for_now_command(engine_control),
                Ok(()) = queue_changes.recv() => abort_for_now_command(engine_control),
            }
        }
    }
}

/// Maps to: CC `print.ts:2712-2726`, what a scheduled task's fire queues: the
/// prompt under a new uuid, `later`, `isMeta` (system-generated: without it
/// the prompt would show in the transcript when it fires mid-turn), and the
/// `cron` workload for the billing header. The ask takes `isMeta`
/// (`print.ts:2154`), so the prompt is a meta user message: not
/// acknowledged, hidden in the transcript.
fn scheduled_task_command(prompt: &str) -> crate::utils::message_queue_manager::QueuedCommand {
    use crate::utils::message_queue_manager::{QueuePriority, QueuedCommand};
    QueuedCommand {
        uuid: Some(uuid::Uuid::new_v4().to_string()),
        priority: QueuePriority::Later,
        is_meta: true,
        workload: Some(crate::utils::workload_context::WORKLOAD_CRON.to_string()),
        ..QueuedCommand::new(prompt, "prompt")
    }
}

/// Maps to: CC `print.ts:2709-2733` with `cronScheduler.ts`'s timers: print's
/// scheduler — no `dir`, so the project root's lock and file
/// (`cronScheduler.ts:157`); no `onFireTask`, so a fire is `onFire(t.prompt)`
/// (`:293-297`), the lead's and a teammate's alike; no assistant mode;
/// `getCronJitterConfig`, a GrowthBook read, at its default. Each tick is
/// CC's 1 s timers (`CronScheduler::on_tick`), with `isLoading` read then:
/// `running || inputClosed`. The input closing stops it (`print.ts:4125`).
/// A scheduler whose input closed before it started does not enable: CC's
/// `start()` calls `enable()`, which returns at the `stopped` checks after
/// its awaits (`cronScheduler.ts:403-416`); what `start()` does before them
/// (auto-enabling scheduled tasks, `:478-485`) only the scheduler reads.
/// `ticks` replaces the 1 s interval for a test.
async fn drive_print_cron_scheduler(
    on_fire: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    input_closed: async_channel::Receiver<()>,
    ticks: Option<async_channel::Receiver<()>>,
) {
    use crate::utils::cron_scheduler::{CHECK_INTERVAL_MS, CronScheduler, CronSchedulerOptions};
    if input_closed.is_closed() {
        return;
    }
    let mut scheduler = CronScheduler::create(CronSchedulerOptions {
        on_fire: Box::new({
            let on_fire = on_fire.clone();
            move |prompt| on_fire(prompt)
        }),
        assistant_mode: false,
        get_jitter_config: Some(Box::new(|| {
            crate::utils::cron_tasks::DEFAULT_CRON_JITTER_CONFIG.clone()
        })),
        is_killed: Some(Box::new(|| {
            !crate::tools::schedule_cron_tool::prompt::is_kairos_cron_enabled()
        })),
    });
    scheduler.start();
    // `setInterval`: the first tick a period after the start.
    let period = std::time::Duration::from_millis(CHECK_INTERVAL_MS);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let tick = async {
            match &ticks {
                Some(ticks) => ticks.recv().await.is_ok(),
                None => {
                    interval.tick().await;
                    true
                }
            }
        };
        tokio::select! {
            biased;
            // Never sent to: it ends when the input closes.
            _ = input_closed.recv() => break,
            ticked = tick => {
                if !ticked {
                    break;
                }
                let is_loading = running.load(std::sync::atomic::Ordering::SeqCst)
                    || input_closed.is_closed();
                for task in scheduler.on_tick(is_loading) {
                    on_fire(&task.prompt);
                }
            }
        }
    }
    scheduler.stop();
}

/// Maps to: CC `structuredIO.ts:333-463` `processLine`, for one line the
/// stdin reader read: parsed, with what `processLine` handles itself. A
/// keep-alive and an environment update are taken here (`:343-360`); every
/// control_response closes its lifecycle, a duplicate or an orphan too
/// (`:362-373`), settles the request waiting for it and is echoed with replay
/// on (`:374-430`). A `control_cancel_request` settles the request it names,
/// the port's own (CC ignores the type, `:432-437`). `None` is CC's
/// `undefined`: nothing goes on to the stdin loop. A line that cannot be
/// parsed exits the process (`:457-462`).
fn process_line(
    line: std::io::Result<String>,
    line_number: usize,
    bridge: &SdkControlBridge,
    replay_control_responses: bool,
) -> Option<Result<StructuredInput, String>> {
    let parsed = match line {
        Ok(line) => parse_stream_json_line(&line, line_number),
        Err(error) => Err(StreamInputError::Reported(format!(
            "failed to read stream-json line {line_number}: {error}"
        ))),
    };
    let parsed = match parsed {
        Ok(parsed) => parsed,
        // CC `cli/structuredIO.ts:457-462` — `processLine`'s catch prints the
        // offending line and `process.exit(1)`s, so a malformed stdin line
        // ends the session rather than being reported as one bad turn.
        // `exit_process` is this port's established `process.exit`
        // (`main.rs`, `entrypoints/cli.rs`): it drains the cleanup registry,
        // which Node's exit handlers do here too.
        Err(StreamInputError::Fatal(message)) => {
            eprintln!("{message}");
            crate::utils::cleanup_registry::exit_process(1);
        }
        Err(StreamInputError::Reported(message)) => return Some(Err(message)),
    };
    match parsed {
        StructuredInput::KeepAlive => None,
        StructuredInput::EnvironmentUpdate(variables) => {
            crate::cli::structured_io::apply_environment_update(&variables);
            None
        }
        StructuredInput::ControlCancel(request_id) => {
            let sender = bridge
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&request_id);
            if let Some(sender) = sender {
                // The request is settled, as an answer settles it (`:400`):
                // a later answer for its tool use is not an orphan.
                bridge.track_resolved_tool_use_id(&request_id);
                let _ = sender.send_blocking(ControlResponseInput {
                    request_id,
                    subtype: "error".to_string(),
                    response: None,
                    error: Some("Control request cancelled by SDK host".to_string()),
                });
            }
            None
        }
        StructuredInput::ControlResponse(response, uuid) => {
            if let Some(uuid) = &uuid {
                crate::utils::command_lifecycle::notify_command_lifecycle(
                    uuid,
                    crate::utils::command_lifecycle::CommandLifecycleState::Completed,
                );
            }
            let sender = bridge
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&response.request_id);
            let Some(sender) = sender else {
                // CC `:376-398`: an answer no request waits for. One for a
                // tool use already resolved — a duplicate or late delivery —
                // is dropped; any other goes to the orphan handler, print's
                // `handleOrphanedPermissionResponse` (`print.ts:2764-2778`),
                // which the stdin loop runs.
                let tool_use_id = (response.subtype == "success")
                    .then(|| response.response.as_ref())
                    .flatten()
                    .and_then(|payload| payload.get("toolUseID"))
                    .and_then(serde_json::Value::as_str);
                if let Some(tool_use_id) =
                    tool_use_id.filter(|tool_use_id| bridge.is_resolved_tool_use_id(tool_use_id))
                {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Ignoring duplicate control_response for already-resolved toolUseID={tool_use_id} request_id={}",
                        response.request_id
                    ));
                    return None;
                }
                return Some(Ok(StructuredInput::OrphanedPermission(response)));
            };
            {
                // CC `:400`: the request's tool use is resolved.
                bridge.track_resolved_tool_use_id(&response.request_id);
                let _ = sender.send_blocking(response.clone());
                if replay_control_responses {
                    let mut payload = serde_json::Map::from_iter([
                        ("subtype".to_string(), serde_json::json!(response.subtype)),
                        (
                            "request_id".to_string(),
                            serde_json::json!(response.request_id),
                        ),
                    ]);
                    if let Some(value) = &response.response {
                        payload.insert("response".to_string(), value.clone());
                    }
                    if let Some(error) = &response.error {
                        payload.insert("error".to_string(), error.clone().into());
                    }
                    json_line(serde_json::json!({
                        "type": "control_response",
                        "response": payload,
                    }));
                }
            }
            None
        }
        parsed => Some(Ok(parsed)),
    }
}

/// What print's stdin loop does with an input as soon as it arrives
/// (`print.ts:2816-2849`), done on the reader thread because the loop's
/// other work waits while `run()` holds the main task. An event handled
/// inline closes its lifecycle first (`:2819-2828`); a user line counts
/// toward the prompts the engine has queued; `interrupt` and `end_session`
/// abort the running ask and a suggestion being generated, and drop one
/// deferred behind a held result, and an `interrupt` is answered here
/// (`:2830-2862`). `false` when nothing goes on to the main loop.
fn take_on_arrival(
    input: &Result<StructuredInput, String>,
    engine_control: &crate::query_engine::QueryEngineControl,
    suggestion: &SharedSuggestionState,
) -> bool {
    let event_id = match input {
        Ok(StructuredInput::Control(_, uuid) | StructuredInput::UnmappedSystem(uuid)) => {
            uuid.clone()
        }
        Ok(StructuredInput::History(_, raw)) => line_event_id(raw),
        _ => None,
    };
    if let Some(uuid) = &event_id {
        crate::utils::command_lifecycle::notify_command_lifecycle(
            uuid,
            crate::utils::command_lifecycle::CommandLifecycleState::Completed,
        );
    }
    match input {
        Ok(StructuredInput::User(user)) => {
            if !user.is_empty_prompt() {
                engine_control.queue_user();
            }
            true
        }
        Ok(StructuredInput::Control(control, _)) => {
            let subtype = control
                .request
                .get("subtype")
                .and_then(serde_json::Value::as_str);
            if matches!(subtype, Some("interrupt" | "end_session")) {
                engine_control.interrupt();
                let mut suggestion = suggestion
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(abort) = suggestion.abort_controller.take() {
                    abort.abort();
                }
                suggestion.pending_suggestion = None;
            }
            if subtype == Some("interrupt") {
                control_success(&control.request_id, None);
                return false;
            }
            true
        }
        // `:4041-4046` takes nothing in for it.
        Ok(StructuredInput::UnmappedSystem(_)) => false,
        _ => true,
    }
}

async fn run_stream_json(
    config: &CliConfig,
    schema: Option<serde_json::Value>,
    user_specified_model: Option<String>,
) -> i32 {
    // A4: the source headless restore is awaited. Its retained synchronous
    // Rust readers may await plugins on this process executor, so do not block
    // the current-thread print loop while those readers run.
    let resume_config = config.clone();
    let output_format = effective_output_format(config);
    let resume_seed = match tokio::task::spawn_blocking(move || {
        load_headless_resume(&resume_config, &output_format)
    })
    .await
    {
        Ok(Ok(seed)) => seed,
        Ok(Err(())) => return 1,
        Err(error) => return fail(&error.to_string()),
    };
    // CC `print.ts:787-793`, after `loadInitialMessages`.
    if headless_verbose(config, "stream-json").is_none() {
        return fail(STREAM_JSON_REQUIRES_VERBOSE);
    }
    let workspace_trusted = crate::utils::config::check_has_trust_dialog_accepted();
    crate::main::initialize_lsp_if_trusted(workspace_trusted);
    let mcp_configs = match resolve_headless_mcp_configs(config).await {
        Ok(mcp_configs) => mcp_configs,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    if let Some(message) = headless_org_validation_failure().await {
        eprintln!("{message}");
        return 1;
    }
    let initial_mcp = connect_headless_mcp(mcp_configs).await;

    let sdk_control = SdkControlBridge::default();
    let can_use_tool = get_can_use_tool_fn(
        config.permission_prompt_tool.as_deref(),
        &sdk_control,
        on_permission_prompt(),
    );
    // CC print.ts:2189-2198 — MCP elicitations forward to the SDK consumer as
    // `elicitation` control requests instead of queuing for a dialog that
    // headless mode never renders.
    let handle_elicitation = sdk_handle_elicitation(&sdk_control);
    // SDK input requires stream-json output, which requires `--verbose`:
    // every message is written as it comes, and the last one decides the
    // exit code (`print.ts:972-974`).
    let output: SharedHeadlessOutput = std::sync::Arc::new(std::sync::Mutex::new(
        HeadlessOutput::new("stream-json", true),
    ));
    // CC `print.ts:1129-1140`: rate-limit events join the same queue.
    let listener_output = output.clone();
    let _rate_limit_listener = SdkRateLimitListener::new(std::sync::Arc::new(move |event| {
        write_output(&listener_output, event);
    }));
    register_permission_mode_status(&output);
    let commands = match headless_launch_commands(config, &initial_mcp).await {
        Ok(commands) => commands,
        Err(error) => return fail(&error),
    };
    let turn_result = TurnResult::default();
    let turn_interruption_state = resume_seed
        .as_ref()
        .and_then(QueryEngineResumeSeed::turn_interruption_state)
        .cloned();
    let mut engine = QueryEngine::new(QueryEngineConfig {
        cli_config: config.clone(),
        schema,
        resume_seed,
        mcp_state: Some(initial_mcp),
        output_sink: Some(headless_engine_sink(output.clone(), turn_result.clone())),
        can_use_tool,
        handle_elicitation: handle_elicitation.clone(),
        user_specified_model,
        commands,
    });
    resume_interrupted_turn(&mut engine, turn_interruption_state);
    let engine_control = engine.control_handle();
    crate::utils::process_signals::on(
        crate::utils::process_signals::Signal::Int,
        sigint_handler(engine_control.clone()),
    );

    let (input_tx, input_rx) = async_channel::unbounded::<Result<StructuredInput, String>>();
    let reader_engine_control = engine_control.clone();
    let reader_sdk_control = sdk_control.clone();
    let replay_control_responses = config.replay_user_messages;
    let suggestion = SharedSuggestionState::default();
    let reader_suggestion = suggestion.clone();
    std::thread::Builder::new()
        .name("sdk-stdin-reader".to_string())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut line_number = 0usize;
            while let Some(line) = next_stream_json_line(&mut stdin) {
                line_number += 1;
                let Some(input) = process_line(
                    line,
                    line_number,
                    &reader_sdk_control,
                    replay_control_responses,
                ) else {
                    continue;
                };
                if !take_on_arrival(&input, &reader_engine_control, &reader_suggestion) {
                    continue;
                }
                if input_tx.send_blocking(input).is_err() {
                    break;
                }
            }
            // CC `cli/structuredIO.ts:254-260` — `read()`'s close tail. Once
            // the input is exhausted CC sets `inputClosed` and rejects every
            // entry of `pendingRequests`, so an SDK host that closes stdin
            // while a `can_use_tool` / `hook_callback` / `elicitation` request
            // is in flight terminates it instead of leaving it hanging. This
            // thread IS that stream: `next_stream_json_line` returning `None`
            // is the `for await` completing (`:244-247`).
            //
            // The other way out of the loop — `send_blocking` failing because
            // `run_stream_json` has stopped receiving — is not CC's EOF, but it
            // ends the same producer, so a still-parked request would hang for
            // the same reason. Both exits close.
            reader_sdk_control.close_input();
        })
        .expect("failed to spawn SDK stdin reader");

    let mut session = HeadlessStreaming::new(
        engine,
        output.clone(),
        sdk_control,
        handle_elicitation,
        turn_result,
        suggestion,
        input_rx,
        config.replay_user_messages,
        config.workload.clone(),
    );
    if let Err(error) = session.read_input().await {
        // `print.ts:2424-2452`: `run()` threw; the result goes out and the
        // session shuts down with 1.
        json_line(ask_error_result(&error));
        return 1;
    }
    output
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(config)
}

/// Maps to: CC `print.ts:3011-3016`, the stdin loop's `cancel_async_message`
/// branch: the queued commands under that uuid leave the queue.
/// `cmd.uuid === targetUuid`, so a request without one takes the commands
/// without one, and one that is not a string takes none. It needs no engine,
/// so a turn running is no reason to wait — it waits only behind an input
/// held for the engine ([`HeadlessInput::take_without_engine`]).
fn cancel_async_message(control: &ControlInput) {
    let target = control.request.get("message_uuid");
    let removed =
        crate::utils::message_queue_manager::dequeue_all_matching(|command| match target {
            None => command.uuid.is_none(),
            Some(serde_json::Value::String(target)) => {
                command.uuid.as_deref() == Some(target.as_str())
            }
            Some(_) => false,
        });
    control_success(
        &control.request_id,
        Some(serde_json::json!({"cancelled": !removed.is_empty()})),
    );
}

async fn handle_control_request(
    control: ControlInput,
    initialized: &mut bool,
    prompt_suggestions: &mut bool,
    engine: &mut QueryEngine,
    sdk_control: &SdkControlBridge,
    elicitation_registered: &ElicitationRegistered,
    register_elicitation: &dyn Fn(&[crate::services::mcp::types::McpServerConnection]),
    claude_oauth: &ClaudeOAuthSlot,
) -> bool {
    let subtype = control
        .request
        .get("subtype")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    match subtype {
        "initialize" => {
            // `:2894-2902`, after `handleInitializeRequest` returns — an
            // "Already initialized" one included: an SDK that asked for
            // suggestions gets them, which a non-interactive session's
            // `shouldEnablePromptSuggestion()` does not allow on its own.
            // The field is a boolean (`controlSchemas.ts:69`).
            let suggestions_requested = control
                .request
                .get("promptSuggestions")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if *initialized {
                control_error(&control.request_id, "Already initialized");
                if suggestions_requested {
                    let _ = engine.enable_prompt_suggestions().await;
                }
                return false;
            }
            if let Some(prompt) = control
                .request
                .get("systemPrompt")
                .and_then(serde_json::Value::as_str)
            {
                engine.set_system_prompt(prompt.to_string());
            }
            if let Some(prompt) = control
                .request
                .get("appendSystemPrompt")
                .and_then(serde_json::Value::as_str)
            {
                engine.set_append_system_prompt(prompt.to_string());
            }
            // `:4376-4377`.
            if let Some(enabled) = control
                .request
                .get("promptSuggestions")
                .and_then(serde_json::Value::as_bool)
            {
                *prompt_suggestions = enabled;
            }
            let mut stdin_agents = Vec::new();
            if let Some(agents) = control
                .request
                .get("agents")
                .and_then(serde_json::Value::as_object)
            {
                stdin_agents = crate::tools::agent_tool::load_agents_dir::parse_agents_from_json(
                    &serde_json::Value::Object(agents.clone()),
                    crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::FlagSettings,
                );
                let mut merged = crate::bootstrap::state::get_cli_agents_json()
                    .and_then(|agents| agents.as_object().cloned())
                    .unwrap_or_default();
                merged.extend(agents.clone());
                crate::bootstrap::state::set_cli_agents_json(Some(merged.into()));
                engine.refresh_agent_definitions();
            }
            // CC `print.ts:4385-4396`: `--agent` may name an agent only the SDK
            // defines, which the launch lookup missed. An agent the launch
            // found is already the main-thread type, so one not yet resolved
            // can only be among these. The agent's system prompt, model and
            // `initialPrompt` that CC applies with it are not ported.
            if let Some(agent) = engine.agent().filter(|agent| !agent.is_empty()) {
                let already_resolved =
                    crate::bootstrap::state::get_main_thread_agent_type().as_deref() == Some(agent);
                if !already_resolved
                    && stdin_agents
                        .iter()
                        .any(|definition| definition.agent_type == agent)
                {
                    crate::bootstrap::state::set_main_thread_agent_type(Some(agent.to_string()));
                }
            }
            // CC print.ts:4433-4448 — the initialize request registers SDK
            // callback hooks: each hookCallbackId becomes a HookCallback that
            // calls back into the consumer via a hook_callback control request.
            if let Some(hooks) = control
                .request
                .get("hooks")
                .and_then(serde_json::Value::as_object)
            {
                let mut registered = std::collections::HashMap::new();
                for (event, matchers) in hooks {
                    let Some(matchers) = matchers.as_array() else {
                        continue;
                    };
                    let matchers = matchers
                        .iter()
                        .filter_map(|matcher| {
                            let callback_ids = matcher.get("hookCallbackIds")?.as_array()?;
                            let timeout =
                                matcher.get("timeout").and_then(serde_json::Value::as_u64);
                            let hooks = callback_ids
                                .iter()
                                .filter_map(|id| id.as_str())
                                .map(|callback_id| {
                                    crate::schemas::hooks::RegisteredHook::Callback(
                                        create_hook_callback(
                                            sdk_control,
                                            callback_id.to_string(),
                                            timeout,
                                        ),
                                    )
                                })
                                .collect();
                            Some(crate::schemas::hooks::RegisteredHookMatcher {
                                matcher: matcher
                                    .get("matcher")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                                hooks,
                                ..Default::default()
                            })
                        })
                        .collect();
                    registered.insert(event.clone(), matchers);
                }
                crate::bootstrap::state::register_hook_callbacks(registered);
            }
            if let Some(requested_schema) = control.request.get("jsonSchema") {
                // CC print.ts:4450-4452 stores the init-control schema
                // unconditionally and unvalidated; an invalid schema only
                // shows up later as a silently absent StructuredOutput tool
                // (main.tsx:2781-2801). The argv schema still wins for tool
                // creation (print.ts:1493) — see QueryEngine's two slots.
                engine.set_init_schema(requested_schema.clone());
            }
            // Maps to print.ts:2880 await handleInitializeRequest, followed
            // by initialized=true: the response completes before that flag.
            match initialize_control_response(engine.commands().clone()).await {
                Ok(response) => {
                    control_success(&control.request_id, Some(response));
                    *initialized = true;
                }
                Err(error) => control_error(&control.request_id, &error.to_string()),
            }
            if suggestions_requested {
                let _ = engine.enable_prompt_suggestions().await;
            }
        }
        "set_model" => {
            let requested = control
                .request
                .get("model")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("default");
            let model = if requested == "default" {
                crate::utils::model::model::get_default_main_loop_model()
            } else {
                requested.to_string()
            };
            // CC `print.ts:2939-2940`: `activeUserSpecifiedModel = model` and
            // `setMainLoopModelOverride(model)`, so `getMainLoopModel()`
            // readers see the switch too.
            crate::bootstrap::state::set_main_loop_model_override(Some(Some(model.clone())));
            engine.set_model(model);
            control_success(&control.request_id, None);
        }
        "set_max_thinking_tokens" => {
            match control.request.get("max_thinking_tokens") {
                Some(serde_json::Value::Null) | None => engine.set_thinking(None),
                Some(value) if value.as_i64() == Some(0) => {
                    engine.set_thinking(Some(crate::utils::thinking::ThinkingConfig::Disabled));
                }
                Some(value) if value.as_i64().is_some_and(|tokens| tokens > 0) => {
                    engine.set_thinking(Some(crate::utils::thinking::ThinkingConfig::Enabled {
                        budget_tokens: value.as_i64(),
                    }));
                }
                _ => {
                    control_error(
                        &control.request_id,
                        "max_thinking_tokens must be null or a non-negative integer",
                    );
                    return false;
                }
            }
            control_success(&control.request_id, None);
        }
        "set_permission_mode" => {
            let requested = control
                .request
                .get("mode")
                .and_then(serde_json::Value::as_str);
            // CC validates nothing here (`structuredIO.ts:333-456`): any mode
            // string becomes the mode and is echoed back. One the port's
            // `PermissionMode` cannot hold is refused instead (the engine
            // still takes the ultraplan flag) — a Rust-only deviation.
            let mode = requested.and_then(
                crate::utils::permissions::permission_mode::internal_permission_mode_from_string,
            );
            let ultraplan = control
                .request
                .get("ultraplan")
                .and_then(serde_json::Value::as_bool);
            // `print.ts:2918-2932`: the handler sends the response
            // (`handleSetPermissionMode`, `:4568-4642`, `{mode}` echoing the
            // request); the status line comes from the mode listener the
            // store's onChange calls (`:1059-1078`).
            let requested = requested.unwrap_or_default().to_string();
            let _ = engine
                .set_permission_mode(mode, ultraplan, |outcome| match outcome {
                    Ok(()) => control_success(
                        &control.request_id,
                        Some(serde_json::json!({"mode": requested})),
                    ),
                    Err(error) => control_error(&control.request_id, error),
                })
                .await;
        }
        "mcp_status" => {
            // CC `print.ts:1612-1614` `buildMcpServerStatuses` reads
            // `getAppState().mcp`.
            let servers = build_mcp_server_statuses(&engine.mcp_state());
            control_success(
                &control.request_id,
                Some(serde_json::json!({"mcpServers": servers})),
            );
        }
        "channel_enable" => {
            // CC `print.ts:3297-3309`: the pool is the clients `mcp_status`
            // reads.
            handle_channel_enable(
                &control.request_id,
                control.request.get("serverName"),
                &engine.mcp_state().clients,
            );
        }
        "mcp_reconnect" => {
            let Some(server_name) = control
                .request
                .get("serverName")
                .and_then(serde_json::Value::as_str)
            else {
                control_error(&control.request_id, "serverName is required");
                return false;
            };
            // CC `print.ts:3136` `elicitationRegistered.delete(serverName)`.
            elicitation_registered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(server_name);
            // CC `print.ts:3134` `const currentAppState = getAppState()` is
            // one of the sources the config is looked up in (`:3142-3150`).
            let config = engine
                .mcp_state()
                .clients
                .iter()
                .find(|server| server.name() == server_name)
                .map(|server| server.config().clone());
            let Some(config) = config else {
                control_error(
                    &control.request_id,
                    &format!("Server not found: {server_name}"),
                );
                return false;
            };
            let server =
                crate::services::mcp::use_manage_mcp_connections::reconnect_mcp_server_once(
                    server_name,
                    &config,
                )
                .await;
            let error = mcp_reconnect_error(&server.server);
            // CC `print.ts:3154-3175`: the handler's `setAppState`.
            engine.set_app_state(|state| set_app_state_mcp_server(state, server_name, &server));
            // CC `:3194-3196`: a connected result gets the elicitation
            // handlers and its channel handler at once.
            if server.server.as_connected().is_some() {
                register_elicitation(std::slice::from_ref(&server.server));
                reregister_channel_handler_after_reconnect(&server.server);
            }
            crate::services::mcp::use_manage_mcp_connections::apply_mcp_server_update(
                engine.mcp_state_mut(),
                server,
            );
            match error {
                None => control_success(&control.request_id, None),
                Some(error) => control_error(&control.request_id, &error),
            }
        }
        "mcp_toggle" => {
            let Some(server_name) = control
                .request
                .get("serverName")
                .and_then(serde_json::Value::as_str)
            else {
                control_error(&control.request_id, "serverName is required");
                return false;
            };
            // CC `print.ts:3209` `elicitationRegistered.delete(serverName)`.
            elicitation_registered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(server_name);
            let Some(enabled) = control
                .request
                .get("enabled")
                .and_then(serde_json::Value::as_bool)
            else {
                control_error(&control.request_id, "enabled is required");
                return false;
            };
            // CC `print.ts:3203` `const currentAppState = getAppState()`.
            let state = engine.mcp_state();
            let config = state
                .clients
                .iter()
                .find(|server| server.name() == server_name)
                .map(|server| server.config().clone());
            let Some(config) = config else {
                control_error(
                    &control.request_id,
                    &format!("Server not found: {server_name}"),
                );
                return false;
            };
            let currently_enabled = state
                .clients
                .iter()
                .find(|server| server.name() == server_name)
                .is_some_and(|server| {
                    server.connection_type()
                        != crate::services::mcp::types::McpServerConnectionType::Disabled
                });
            if currently_enabled == enabled {
                control_success(&control.request_id, None);
                return false;
            }
            match crate::services::mcp::use_manage_mcp_connections::toggle_mcp_server_once(
                server_name,
                &state,
                &config,
            )
            .await
            {
                Ok(server) => {
                    // CC `:3285-3295`: enabling reports a reconnect that did
                    // not end connected.
                    let error = enabled
                        .then(|| mcp_reconnect_error(&server.server))
                        .flatten();
                    // CC `print.ts:3236-3254` (disable) and `:3259-3275`
                    // (enable): the handler's `setAppState`.
                    engine.set_app_state(|state| {
                        set_app_state_mcp_server(state, server_name, &server)
                    });
                    // CC `:3285-3287`: an enable that connected gets the
                    // elicitation handlers and its channel handler at once,
                    // as `mcp_reconnect` does.
                    if enabled && server.server.as_connected().is_some() {
                        register_elicitation(std::slice::from_ref(&server.server));
                        reregister_channel_handler_after_reconnect(&server.server);
                    }
                    crate::services::mcp::use_manage_mcp_connections::apply_mcp_server_update(
                        engine.mcp_state_mut(),
                        server,
                    );
                    match error {
                        None => control_success(&control.request_id, None),
                        Some(error) => control_error(&control.request_id, &error),
                    }
                }
                Err(error) => control_error(&control.request_id, &error.to_string()),
            }
        }
        "cancel_async_message" => cancel_async_message(&control),
        "seed_read_state" => {
            if let Some(seed) = read_state_seed_from_control(&control.request) {
                engine.seed_read_state(seed);
            }
            control_success(&control.request_id, None);
        }
        "apply_flag_settings" => {
            let Some(incoming) = control
                .request
                .get("settings")
                .and_then(serde_json::Value::as_object)
            else {
                control_error(&control.request_id, "settings must be an object");
                return false;
            };
            // CC `print.ts:3700-3702`: the model before, to detect a switch.
            let prev_model = crate::utils::model::model::get_main_loop_model();
            let mut merged = crate::utils::settings::get_flag_settings_inline()
                .and_then(|settings| settings.as_object().cloned())
                .unwrap_or_default();
            for (key, value) in incoming {
                if value.is_null() {
                    merged.remove(key);
                } else {
                    merged.insert(key.clone(), value.clone());
                }
            }
            crate::utils::settings::set_flag_settings_inline(Some(merged.into()));
            // `:3731-3741`: a model key moves the override, which outranks the
            // settings cascade in `getUserSpecifiedModelSetting()`; `null`
            // clears it. `String(incoming.model)` for anything else.
            if let Some(model) = incoming.get("model") {
                crate::bootstrap::state::set_main_loop_model_override(match model {
                    serde_json::Value::Null => None,
                    other => Some(Some(crate::utils::zod::js_string(other))),
                });
            }
            // `:3745-3752`: only a switch sets `activeUserSpecifiedModel`, to
            // the resolved model.
            let new_model = crate::utils::model::model::get_main_loop_model();
            if new_model != prev_model {
                engine.set_model(new_model);
            }
            control_success(&control.request_id, None);
        }
        "get_settings" => {
            let settings = crate::utils::settings::get_initial_settings();
            // CC `print.ts:3758`: `getMainLoopModel()`.
            let model = crate::utils::model::model::get_main_loop_model();
            control_success(
                &control.request_id,
                Some(serde_json::json!({
                    "effective": settings,
                    "sources": [],
                    "applied": {"model": model, "effort": null}
                })),
            );
        }
        // Maps to CC `cli/print.ts:3783-3812`: fire-and-forget so the Haiku
        // call does not block the stdin loop; the control response is sent
        // when the title resolves. CC reuses the live query abortController
        // when it is not yet aborted; the engine does not expose that
        // controller, so this always takes CC's fallback branch (a fresh
        // controller) — an L1 timing-only difference on interrupt.
        "generate_session_title" => {
            let description = control
                .request
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let persist = control
                .request
                .get("persist")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let request_id = control.request_id.clone();
            tokio::spawn(async move {
                let abort = crate::tool::AbortController::default();
                let title =
                    crate::utils::session_title::generate_session_title(&description, &abort).await;
                if let Some(title) = title.as_deref().filter(|_| persist) {
                    if let Err(error) = crate::utils::session_storage::save_ai_generated_title(
                        &crate::bootstrap::state::get_session_id(),
                        title,
                    ) {
                        // CC wraps this write in try/logError; Rust's error
                        // log channel here is the debug log.
                        crate::utils::debug::log_for_debugging(&format!(
                            "saveAiGeneratedTitle failed: {error}"
                        ));
                    }
                }
                control_success(&request_id, Some(serde_json::json!({ "title": title })));
            });
        }
        // Maps to CC `cli/print.ts:3772-3781`: SDK and TaskStopTool share
        // `tasks/stopTask.ts` rather than maintaining separate kill logic.
        "stop_task" => {
            let Some(task_id) = control
                .request
                .get("task_id")
                .and_then(serde_json::Value::as_str)
            else {
                control_error(&control.request_id, "task_id is required");
                return false;
            };
            // CC `print.ts:3775-3778`: print's own `getAppState`/`setAppState`.
            let app_store = engine.app_store().cloned();
            let app_state = app_store
                .as_ref()
                .map(|store| store.get())
                .unwrap_or_default();
            match crate::tasks::stop_task::stop_task(task_id, &app_state, app_store.as_ref()).await
            {
                Ok(_) => control_success(
                    &control.request_id,
                    Some(serde_json::Value::Object(Default::default())),
                ),
                Err(error) => control_error(&control.request_id, &error.to_string()),
            }
        }
        "interrupt" => control_success(&control.request_id, None),
        "end_session" => {
            control_success(&control.request_id, None);
            return true;
        }
        "get_context_usage" => match engine.context_usage_context().await {
            // Maps to print.ts's awaited collectContextData. Its sync adapter
            // can rediscover commands after cache invalidation.
            Ok(context) => {
                match tokio::task::spawn_blocking(move || context_usage_response(&context)).await {
                    Ok(response) => control_success(&control.request_id, Some(response)),
                    Err(error) => control_error(&control.request_id, &error.to_string()),
                }
            }
            Err(error) => control_error(&control.request_id, &error),
        },
        "claude_authenticate" => claude_authenticate(&control, claude_oauth).await,
        "claude_oauth_callback" | "claude_oauth_wait_for_completion" => {
            claude_oauth_callback_or_wait(&control, subtype, claude_oauth);
        }
        other => control_error(
            &control.request_id,
            &format!("Unsupported control request subtype: {other}"),
        ),
    }
    false
}

/// Maps to: CC `cli/print.ts:2797-2805` `claudeOAuth`, the in-flight
/// Anthropic OAuth flow (`claude_authenticate`). Single-slot: a second
/// authenticate request cleans up the first. The service holds the PKCE
/// verifier and the localhost listener; the flow settles after
/// `installOAuthTokens`, by when the token caches are cleared and the next API
/// call picks up the new credentials.
///
/// Shared, as the flow's own `.finally` empties it from the task that runs
/// the flow.
type ClaudeOAuthSlot = std::sync::Arc<std::sync::Mutex<Option<ClaudeOAuth>>>;

struct ClaudeOAuth {
    service: std::sync::Arc<crate::services::oauth::OAuthService>,
    /// CC's `flow` promise: every awaiter sees the one settlement, the
    /// rejection as `errorMessage(error)`.
    flow: futures::future::Shared<futures::future::BoxFuture<'static, Result<(), String>>>,
}

fn lock_claude_oauth(slot: &ClaudeOAuthSlot) -> std::sync::MutexGuard<'_, Option<ClaudeOAuth>> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// CC's `void` work in this session (PORTING.md A3/A5): on the process
/// runtime, which print's session runtime is ([`run`] publishes it), in the
/// caller's stores. Without one (an embedding that published none) the work
/// is not started, as `services/oauth/mod.rs#detach` does not start its own.
fn spawn_detached_session_work(future: impl std::future::Future<Output = ()> + Send + 'static) {
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        crate::utils::debug::log_for_debugging("print: no process runtime for detached work");
        return;
    };
    runtime.spawn(crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(future));
}

/// Maps to: CC `cli/print.ts:3514-3607`, the `claude_authenticate` request:
/// Anthropic OAuth over the control channel. The SDK client owns the user's
/// browser (the session is headless), so both URLs go back and the flow
/// waits: the automatic one reaches the localhost listener if the browser is
/// on this host, and the manual one's success page shows `code#state` for
/// `claude_oauth_callback`.
///
/// `loginWithClaudeAi ?? true` is the value as sent (CC's stdin does not check
/// a request against a schema): the events carry it, and its truthiness picks
/// the authorize URL.
///
/// A flow that a later request replaced while it waited for its code stays a
/// pending task on the process runtime until the process ends, where CC's
/// promise is collected; its listener is closed and its resolver dropped, so
/// it holds no port.
async fn claude_authenticate(control: &ControlInput, claude_oauth: &ClaudeOAuthSlot) {
    use futures::FutureExt as _;
    let login_with_claude_ai = match control.request.get("loginWithClaudeAi") {
        None | Some(serde_json::Value::Null) => serde_json::Value::Bool(true),
        Some(value) => value.clone(),
    };

    // Clean up any prior flow. cleanup() closes the localhost listener and
    // forgets the manual resolver. The prior flow is left pending (the
    // listener's close does not settle it).
    if let Some(prior) = lock_claude_oauth(claude_oauth).as_ref() {
        prior.service.cleanup();
    }

    crate::services::analytics::log_event(
        "tengu_oauth_flow_start",
        serde_json::json!({ "loginWithClaudeAi": login_with_claude_ai }),
    );

    let service = std::sync::Arc::new(crate::services::oauth::OAuthService::new());
    let (url_resolver, url_promise) = futures::channel::oneshot::channel::<(String, String)>();
    let flow = {
        let service = std::sync::Arc::clone(&service);
        let slot = std::sync::Arc::clone(claude_oauth);
        async move {
            let result: anyhow::Result<()> = async {
                let tokens = service
                    .start_oauth_flow(
                        move |manual_url, automatic_url| async move {
                            // automaticUrl is always defined when skipBrowserOpen
                            // is set.
                            let _ =
                                url_resolver.send((manual_url, automatic_url.unwrap_or_default()));
                        },
                        crate::services::oauth::StartOAuthFlowOptions {
                            login_with_claude_ai: crate::utils::zod::js_to_boolean(
                                &login_with_claude_ai,
                            ),
                            skip_browser_open: true,
                            ..Default::default()
                        },
                    )
                    .await?;
                // installOAuthTokens: performLogout (clear stale state) →
                // store profile → saveOAuthTokensIfNeeded →
                // clearOAuthTokenCache → clearAuthRelatedCaches.
                crate::cli::handlers::auth::install_oauth_tokens(&tokens).await?;
                crate::services::analytics::log_event(
                    "tengu_oauth_success",
                    serde_json::json!({ "loginWithClaudeAi": login_with_claude_ai }),
                );
                Ok(())
            }
            .await;
            // CC's `.finally`.
            service.cleanup();
            {
                let mut slot = lock_claude_oauth(&slot);
                if slot
                    .as_ref()
                    .is_some_and(|active| std::sync::Arc::ptr_eq(&active.service, &service))
                {
                    *slot = None;
                }
            }
            // CC's `void flow.catch(…)`, after the `.finally`.
            result.map_err(|error| {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!(
                        "claude_authenticate flow ended: {}",
                        crate::utils::errors::js_error_string(&error)
                    ),
                    crate::utils::debug::DebugLogLevel::Info,
                );
                error.to_string()
            })
        }
    };
    let flow = crate::utils::process_runtime::AsyncContextSnapshot::capture()
        .scope(flow)
        .boxed()
        .shared();
    // Set before the flow runs, so its `.finally` comes after, as in CC.
    *lock_claude_oauth(claude_oauth) = Some(ClaudeOAuth {
        service,
        flow: flow.clone(),
    });
    // CC's promise runs to its end whoever awaits it.
    spawn_detached_session_work(flow.clone().map(drop));

    // Race against the flow: if it fails before handing over the URLs (the
    // listener does not start), the URLs would never come and the stdin loop
    // would wedge. The flow ending first otherwise is unreachable in practice
    // (it is suspended on the same URLs).
    let urls = tokio::select! {
        biased;
        Ok(urls) = url_promise => Ok(urls),
        result = flow => Err(result.err().unwrap_or_else(|| {
            "OAuth flow completed without producing auth URLs".to_string()
        })),
    };
    match urls {
        Ok((manual_url, automatic_url)) => control_success(
            &control.request_id,
            Some(serde_json::json!({
                "manualUrl": manual_url,
                "automaticUrl": automatic_url,
            })),
        ),
        Err(message) => control_error(&control.request_id, &message),
    }
}

/// Maps to: CC `cli/print.ts:3608-3650`, the `claude_oauth_callback` and
/// `claude_oauth_wait_for_completion` requests. The manual code goes in at
/// once, in stdin order, so a later `claude_authenticate` cannot replace the
/// service before it lands. The response waits for the flow on a task of its
/// own: the stdin loop is serial, and the flow may only settle through a
/// later callback on stdin.
///
/// A missing or non-string `authorizationCode` reaches the exchange as an
/// empty string, where CC passes the value as sent (absent, it leaves the
/// body's `code` out); the server rejects both.
fn claude_oauth_callback_or_wait(
    control: &ControlInput,
    subtype: &str,
    claude_oauth: &ClaudeOAuthSlot,
) {
    let active = lock_claude_oauth(claude_oauth)
        .as_ref()
        .map(|active| (std::sync::Arc::clone(&active.service), active.flow.clone()));
    let Some((service, flow)) = active else {
        control_error(&control.request_id, "No active claude_authenticate flow");
        return;
    };
    if subtype == "claude_oauth_callback" {
        let field = |name| {
            control
                .request
                .get(name)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        service.handle_manual_auth_code_input(field("authorizationCode"), field("state"));
    }
    let request_id = control.request_id.clone();
    spawn_detached_session_work(async move {
        match flow.await {
            Ok(()) => control_success(
                &request_id,
                Some(serde_json::json!({
                    "account": sdk_account(
                        crate::utils::auth::get_account_information(),
                        crate::utils::model::providers::get_api_provider().as_str(),
                    ),
                })),
            ),
            Err(message) => control_error(&request_id, &message),
        }
    });
}

/// Maps to: CC `cli/print.ts:4470-4479` and `:3637-3644`, the `account` of
/// the initialize response and of a finished OAuth flow:
/// `getAccountInformation()`'s fields and `getAPIProvider()`, which tells "not
/// logged in" (first party, `tokenSource: none`) from "third party, login not
/// applicable" (no other field). A field CC leaves `undefined` is left out.
fn sdk_account(
    account: Option<crate::utils::auth::UserAccountInfo>,
    api_provider: &str,
) -> serde_json::Value {
    let account = account.unwrap_or_default();
    let mut fields = serde_json::Map::new();
    for (key, value) in [
        ("email", account.email),
        ("organization", account.organization),
        ("subscriptionType", account.subscription),
        ("tokenSource", account.token_source),
        (
            "apiKeySource",
            account
                .api_key_source
                .and_then(crate::utils::auth::ApiKeySource::status_label)
                .map(ToOwned::to_owned),
        ),
    ] {
        if let Some(value) = value {
            fields.insert(key.to_string(), value.into());
        }
    }
    fields.insert("apiProvider".to_string(), api_provider.into());
    fields.into()
}

fn read_state_seed_from_control(
    request: &serde_json::Value,
) -> Option<crate::utils::query_helpers::ReadFileStateEntry> {
    let raw_path = request.get("path")?.as_str()?;
    let observed_mtime = request.get("mtime")?.as_f64()?.floor() as u128;
    // CC `print.ts:3025`: `expandPath(message.request.path)` and nothing more.
    // The key must match what FileEdit and `getChangedFiles` look up (and the
    // Read deny check run on it); a resolved spelling (a symlink target, or
    // Windows' `\\?\` from std `canonicalize`) would miss both.
    let path = crate::utils::path::expand_path(raw_path, None).ok()?;
    let metadata = std::fs::metadata(&path).ok()?;
    let disk_mtime = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    if disk_mtime > observed_mtime {
        return None;
    }
    let mut content = std::fs::read_to_string(&path).ok()?;
    if content.starts_with('\u{feff}') {
        content.remove(0);
    }
    content = content.replace("\r\n", "\n");
    Some(crate::utils::query_helpers::ReadFileStateEntry {
        path: path.to_string_lossy().to_string(),
        content: Some(content),
        timestamp_ms: i64::try_from(disk_mtime).ok(),
        offset: None,
        limit: None,
        is_partial_view: false,
        source: crate::utils::query_helpers::ReadFileStateSource::Read,
    })
}

/// Maps to: CC `cli/print.ts:1474-1500` `buildAllTools(appState)`.
///
/// "Shared tool assembly for ask() and the get_context_usage control request."
/// The headless pool is NOT `getTools()` plus appended MCP tools — CC runs the
/// same `assembleToolPool` → `mergeAndFilterTools` partition-sort the REPL
/// uses (`hooks/useMergedTools.ts:30`), so built-ins are a name-sorted
/// contiguous prefix and MCP tools a name-sorted suffix. That order is what
/// the server's `claude_code_system_cache_policy` prefix-matches against
/// (`tools.ts:354-359`); an insertion-ordered pool defeats it in `-p` mode.
///
/// * `launch_tools` — CC `[...tools, ...sdkTools, ...dynamicMcpState.tools]`
///   (`:1481`): the `main.tsx:2755-2785` `tools` argument, produced by
///   [`crate::main::build_headless_tools`]. The port's `McpState.tools`
///   already carries SDK/dynamic servers, so they enter via `mcp_tools` and
///   the deny filter inside `assemble_tool_pool` instead.
/// * `permission_context` / `mcp_tools` — CC `appState.toolPermissionContext`
///   / `appState.mcp.tools` (`:1475-1478`).
/// * `init_schema_tool` — CC `:1492-1498`: the SDK `initialize` jsonSchema
///   tool, created only when argv had no `--json-schema`, appended AFTER the
///   sorted pool.
///
/// CC `:1487-1491` drops `options.permissionPromptToolName` from the pool;
/// this port only accepts `--permission-prompt-tool=stdio` ([`run`]), which
/// names no tool, so that filter has nothing to remove here.
///
/// Called through `query_engine.rs#build_all_tools_off_executor`, for each ask
/// and for `get_context_usage`, because the Rust engine builds its own pool
/// from `CliConfig` (CC's `print.ts` calls this before handing `tools` to
/// `QueryEngine.ask`, and again in the `get_context_usage` handler); the body
/// stays here with its source.
pub(crate) fn build_all_tools(
    launch_tools: &[crate::types::tools::Tool],
    permission_context: &crate::tool::ToolPermissionContext,
    mcp_tools: &[crate::types::tools::Tool],
    init_schema_tool: Option<crate::types::tools::Tool>,
) -> Vec<crate::types::tools::Tool> {
    // `:1475-1478` `assembleToolPool(appState.toolPermissionContext, appState.mcp.tools)`.
    let assembled = crate::tools::assemble_tool_pool(permission_context, mcp_tools);
    // `:1479-1486` `uniqBy(mergeAndFilterTools(initialTools, assembled, mode), 'name')`
    // — `merge_and_filter_tools` already dedupes by name, so the outer `uniqBy`
    // is a no-op the port does not repeat.
    let mut all_tools = crate::utils::tool_pool::merge_and_filter_tools(
        launch_tools,
        assembled,
        permission_context.mode,
    );
    // `:1492-1498` `if (initJsonSchema && !options.jsonSchema) allTools = [...allTools, tool]`.
    // No dedupe needed: `get_tools` strips StructuredOutput as a special tool.
    all_tools.extend(init_schema_tool);
    all_tools
}

fn context_usage_response(context: &crate::tool::ToolUseContext) -> serde_json::Value {
    // CC hands the collector `customSystemPrompt` and `appendSystemPrompt`
    // (`print.ts:2970-2971`), which `analyzeContextUsage` counts
    // (`analyzeContext.ts:944-946`).
    let mut request = crate::commands::context::ContextCommandRequest::new(context);
    request.system_prompt_overrides = crate::utils::system_prompt::CliSystemPromptOverrides {
        custom: context
            .custom_system_prompt
            .as_deref()
            .map(std::sync::Arc::from),
        append: context
            .append_system_prompt
            .as_deref()
            .map(std::sync::Arc::from),
    };
    let data = crate::commands::context::context::collect_context_data(&request);
    let categories = data
        .categories
        .iter()
        .map(|category| {
            serde_json::json!({
                "name": category.name,
                "tokens": category.tokens,
                "color": format!("{:?}", category.color),
                "isDeferred": category.is_deferred,
            })
        })
        .collect::<Vec<_>>();
    let grid_rows = data
        .grid_rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|square| {
                    serde_json::json!({
                        "color": format!("{:?}", square.color),
                        "isFilled": square.square_fullness > 0.0,
                        "categoryName": square.category_name,
                        "tokens": 0,
                        "percentage": square.square_fullness * 100.0,
                        "squareFullness": square.square_fullness,
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut response = serde_json::Map::new();
    response.insert("categories".to_string(), categories.into());
    response.insert("totalTokens".to_string(), data.total_tokens.into());
    response.insert("maxTokens".to_string(), data.max_tokens.into());
    response.insert("rawMaxTokens".to_string(), data.raw_max_tokens.into());
    response.insert("percentage".to_string(), data.percentage.into());
    response.insert("gridRows".to_string(), grid_rows.into());
    response.insert("model".to_string(), data.model.into());
    response.insert(
        "memoryFiles".to_string(),
        data.memory_files
            .into_iter()
            .map(|file| {
                serde_json::json!({
                    "path": file.path, "type": file.file_type, "tokens": file.tokens
                })
            })
            .collect::<Vec<_>>()
            .into(),
    );
    response.insert(
        "mcpTools".to_string(),
        data.mcp_tools
            .into_iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name, "serverName": tool.server_name,
                    "tokens": tool.tokens, "isLoaded": tool.is_loaded
                })
            })
            .collect::<Vec<_>>()
            .into(),
    );
    response.insert(
        "deferredBuiltinTools".to_string(),
        data.deferred_builtin_tools
            .into_iter()
            .map(|tool| {
                serde_json::json!({
                    "name": tool.name, "tokens": tool.tokens, "isLoaded": tool.is_loaded
                })
            })
            .collect::<Vec<_>>()
            .into(),
    );
    response.insert(
        "systemTools".to_string(),
        data.system_tools
            .into_iter()
            .map(|tool| serde_json::json!({"name": tool.name, "tokens": tool.tokens}))
            .collect::<Vec<_>>()
            .into(),
    );
    response.insert(
        "systemPromptSections".to_string(),
        data.system_prompt_sections
            .into_iter()
            .map(|section| {
                serde_json::json!({
                    "name": section.name, "tokens": section.tokens
                })
            })
            .collect::<Vec<_>>()
            .into(),
    );
    response.insert(
        "agents".to_string(),
        data.agents
            .into_iter()
            .map(|agent| {
                serde_json::json!({
                    "agentType": agent.agent_type,
                    "source": agent.source.display_name(),
                    "tokens": agent.tokens,
                })
            })
            .collect::<Vec<_>>()
            .into(),
    );
    if let Some(commands) = data.slash_commands {
        response.insert(
            "slashCommands".to_string(),
            serde_json::json!({
                "totalCommands": commands.total_commands,
                "includedCommands": commands.included_commands,
                "tokens": commands.tokens,
            }),
        );
    }
    if let Some(skills) = data.skills {
        response.insert(
            "skills".to_string(),
            serde_json::json!({
                "totalSkills": skills.total_skills,
                "includedSkills": skills.included_skills,
                "tokens": skills.tokens,
                // CC `print.ts:2975` spreads `collectContextData`'s result:
                // each skill's `source` is the command's own string.
                "skillFrontmatter": skills.skill_frontmatter.into_iter().map(|skill| {
                    serde_json::json!({
                        "name": skill.name,
                        "source": skill.source.official_name(),
                        "tokens": skill.tokens,
                    })
                }).collect::<Vec<_>>(),
            }),
        );
    }
    if let Some(threshold) = data.auto_compact_threshold {
        response.insert("autoCompactThreshold".to_string(), threshold.into());
    }
    response.insert(
        "isAutoCompactEnabled".to_string(),
        data.is_auto_compact_enabled.into(),
    );
    if let Some(breakdown) = data.message_breakdown {
        response.insert(
            "messageBreakdown".to_string(),
            serde_json::json!({
                "toolCallTokens": breakdown.tool_call_tokens,
                "toolResultTokens": breakdown.tool_result_tokens,
                "attachmentTokens": breakdown.attachment_tokens,
                "assistantMessageTokens": breakdown.assistant_message_tokens,
                "userMessageTokens": breakdown.user_message_tokens,
                "toolCallsByType": breakdown.tool_calls_by_type.into_iter().map(|tool| {
                    serde_json::json!({
                        "name": tool.name, "callTokens": tool.call_tokens,
                        "resultTokens": tool.result_tokens
                    })
                }).collect::<Vec<_>>(),
                "attachmentsByType": breakdown.attachments_by_type.into_iter().map(|attachment| {
                    serde_json::json!({"name": attachment.name, "tokens": attachment.tokens})
                }).collect::<Vec<_>>(),
            }),
        );
    }
    response.insert(
        "apiUsage".to_string(),
        data.api_usage
            .and_then(|usage| serde_json::to_value(usage).ok())
            .unwrap_or(serde_json::Value::Null),
    );
    response.into()
}

/// Maps to: CC `cli/print.ts:3194-3204` (`mcp_reconnect`) and `:3285-3295`
/// (`mcp_toggle` enabling): the error a reconnect that did not end connected
/// reports.
fn mcp_reconnect_error(
    server: &crate::services::mcp::types::McpServerConnection,
) -> Option<String> {
    use crate::services::mcp::types::McpServerConnection;
    match server {
        McpServerConnection::Connected(_) => None,
        McpServerConnection::Failed(failed) => Some(
            failed
                .error
                .clone()
                .unwrap_or_else(|| "Connection failed".to_string()),
        ),
        other => Some(format!(
            "Server status: {}",
            other.connection_type().as_str()
        )),
    }
}

/// Maps to: CC `cli/print.ts:1612 buildMcpServerStatuses` — the
/// `McpServerStatus[]` payload for control responses, shared there by the
/// `mcp_status` and `reload_plugins` handlers.
///
/// NOT the same function as `utils/messages/system_init.rs`'s namesake: that
/// one maps to `systemInit.ts:63`, which emits only `{name, status}` from a
/// single source. The two looked like duplicates in Rust because this one had
/// been written as a copy of that one, emitting 2 of the 8 fields the source
/// returns (`print.ts:1689-1698`).
///
/// Two source behaviours are deliberately absent, both because their
/// subsystems are unported rather than by choice:
/// - CC merges THREE client sources (`:1620-1626`): `appState.mcp.clients`
///   plus `sdkClients` plus `dynamicMcpState.clients`, deduped by name, and
///   two tool sources (`:1615-1618`): `mcp.tools` plus
///   `dynamicMcpState.tools`. Neither extra source exists here yet.
/// - `reload_plugins` is the second caller upstream; not ported, so this has
///   one caller.
/// Maps to: the `setAppState(prev => ({ ...prev, mcp: { ... } }))` of print's
/// `mcp_reconnect` (`print.ts:3154-3175`) and `mcp_toggle` (`:3236-3254`
/// disabling, `:3259-3275` enabling) handlers: one server, updated in place.
///
/// - `clients`: `prev.mcp.clients.map(c => c.name === serverName ?
///   result.client : c)` — an entry of that name is replaced, none is added.
///   A disabled server is `{ name, type: 'disabled', config }`, which is the
///   connection a disable produces.
/// - `tools`: the server's tools (by `getMcpPrefix`) out, the result's in.
/// - `commands`: the server's commands (`commandBelongsToServer`) out, the
///   result's in.
/// - `resources`: the result's when it has any, otherwise the server's key is
///   removed (`omit(prev.mcp.resources, serverName)`).
///
/// This is not the connection manager's flush (`useManageMCPConnections.ts`,
/// `apply_mcp_server_update`), which appends an unknown client and keeps the
/// key of an empty resource list.
fn set_app_state_mcp_server(
    state: &mut crate::state::app_state_store::AppState,
    server_name: &str,
    result: &crate::services::mcp::client::McpConnectionDiscovery,
) {
    let prefix = crate::services::mcp::mcp_string_utils::get_mcp_prefix(server_name);
    let mut mcp = (*state.mcp).clone();
    for client in &mut mcp.clients {
        if client.name() == server_name {
            *client = result.server.clone();
        }
    }
    mcp.tools.retain(|tool| !tool.name.starts_with(&prefix));
    mcp.tools.extend(result.tools.iter().cloned());
    mcp.commands.retain(|command| {
        !crate::services::mcp::utils::command_belongs_to_server(command.name.as_ref(), server_name)
    });
    mcp.commands.extend(result.commands.iter().cloned());
    match result
        .resources
        .as_ref()
        .filter(|resources| !resources.is_empty())
    {
        Some(resources) => {
            mcp.resources
                .insert(server_name.to_owned(), resources.clone());
        }
        None => {
            mcp.resources.remove(server_name);
        }
    }
    state.mcp = std::sync::Arc::new(mcp);
}

fn build_mcp_server_statuses(
    state: &crate::state::app_state_store::McpState,
) -> Vec<serde_json::Value> {
    use crate::services::mcp::types::{McpServerConnection, Transport};

    // Only the feature flags are hoisted: CC's `feature('KAIROS') ||
    // feature('KAIROS_CHANNELS')` is a build constant. `isChannelsEnabled()`
    // and the global config are NOT hoisted — CC reaches them only inside
    // `if (exp['claude/channel'] && ...)` (`:1677-1680`), so a server that
    // never declared the channel capability must not cause them to be read
    // at all. Both have process-level side effects here (config file load +
    // cache, growthbook gate), so hoisting them would run work the source
    // never runs.
    let kairos = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosChannels,
    );

    state
        .clients
        .iter()
        .map(|server| {
            let connected = server.as_connected();

            // CC `:1628-1651` — three shapes, and anything else (ws/sdk) leaves
            // `config` undefined.
            let config = server.config();
            let config_status = match config.transport {
                Transport::Sse | Transport::Http => Some(serde_json::json!({
                    "type": config.transport.as_str(),
                    "url": config.url,
                    "headers": config.headers,
                    "oauth": config.oauth,
                })),
                Transport::ClaudeAiProxy => Some(serde_json::json!({
                    "type": Transport::ClaudeAiProxy.as_str(),
                    "url": config.url,
                    "id": config.id,
                })),
                Transport::Stdio => Some(serde_json::json!({
                    "type": Transport::Stdio.as_str(),
                    "command": config.command,
                    "args": config.args,
                })),
                Transport::SseIde | Transport::Ws | Transport::WsIde | Transport::Sdk => None,
            };

            // CC `:1655-1665` — tools only for connected servers, the
            // server's share of `mcp.tools` (`filterToolsByServer`), each with
            // the three annotations. The `|| undefined` there means a false
            // hint is ABSENT, not `false`.
            let tools = connected.is_some().then(|| {
                crate::services::mcp::utils::filter_tools_by_server(&state.tools, server.name())
                    .iter()
                    .map(|tool| {
                        let mut annotations = serde_json::Map::new();
                        if tool.mcp_annotations.read_only_hint {
                            annotations.insert("readOnly".to_string(), true.into());
                        }
                        if tool.mcp_annotations.destructive_hint {
                            annotations.insert("destructive".to_string(), true.into());
                        }
                        if tool.mcp_annotations.open_world_hint {
                            annotations.insert("openWorld".to_string(), true.into());
                        }
                        serde_json::json!({
                            "name": tool
                                .mcp_info
                                .as_ref()
                                .map_or(&tool.name, |info| &info.tool_name),
                            "annotations": serde_json::Value::Object(annotations),
                        })
                    })
                    .collect::<Vec<_>>()
            });

            let mut status = serde_json::Map::new();
            status.insert("name".to_string(), server.name().to_owned().into());
            status.insert(
                "status".to_string(),
                server.connection_type().as_str().to_string().into(),
            );
            // CC `:1691-1692` — connected only, the server's whole
            // `serverInfo`.
            if let Some(server_info) = connected.and_then(|server| server.server_info.as_ref()) {
                status.insert(
                    "serverInfo".to_string(),
                    serde_json::to_value(server_info).unwrap_or_default(),
                );
            }
            // CC `:1693` — failed only.
            if let McpServerConnection::Failed(failed) = server
                && let Some(error) = failed.error.as_ref()
            {
                status.insert("error".to_string(), error.clone().into());
            }
            if let Some(config_status) = config_status {
                status.insert("config".to_string(), config_status);
            }
            status.insert("scope".to_string(), config.scope.as_str().into());
            if let Some(tools) = tools {
                status.insert("tools".to_string(), tools.into());
            }

            // CC `:1665-1688` — capabilities passthrough with an allowlist
            // pre-filter. The source's comment states the intent: the IDE reads
            // `experimental['claude/channel']` to decide whether to show the
            // Enable-channel prompt, so it is only echoed when `channel_enable`
            // would actually pass the allowlist. Not a security boundary — the
            // handler re-runs the full gate — just avoids dead buttons.
            if kairos
                && let Some(experimental) =
                    connected.and_then(|server| server.capabilities.experimental.as_ref())
            {
                let mut experimental = experimental
                    .iter()
                    .map(|(key, value)| (key.clone(), serde_json::Value::Object(value.clone())))
                    .collect::<serde_json::Map<String, serde_json::Value>>();
                let channel_key =
                    crate::services::mcp::channel_notification::CHANNEL_EXPERIMENTAL_CAPABILITY;
                if experimental.contains_key(channel_key) {
                    // CC `:1678-1680` — both reads happen here, guarded by
                    // the key's presence.
                    let would_pass = crate::services::mcp::channel_allowlist::is_channels_enabled()
                        && crate::services::mcp::channel_allowlist::is_channel_allowlisted(
                            config.plugin_source.as_deref(),
                        );
                    if !would_pass {
                        experimental.remove(channel_key);
                    }
                }
                // CC `:1685-1687` — an empty map leaves `capabilities`
                // undefined rather than emitting `{experimental: {}}`.
                if !experimental.is_empty() {
                    status.insert(
                        "capabilities".to_string(),
                        serde_json::json!({ "experimental": experimental }),
                    );
                }
            }

            serde_json::Value::Object(status)
        })
        .collect()
}

/// Maps to: CC `cli/print.ts:1194-1218`: `getModelOptions()` projected to the
/// SDK model info.
fn sdk_model_infos() -> Vec<serde_json::Value> {
    crate::utils::model::model_options::get_model_options(false)
        .into_iter()
        .map(|option| {
            let value = option
                .value
                .clone()
                .unwrap_or_else(|| "default".to_string());
            let resolved = if value == "default" {
                crate::utils::model::model::get_default_main_loop_model()
            } else {
                crate::utils::model::model::parse_user_specified_model(&value)
            };
            let mut info = serde_json::Map::from_iter([
                ("value".to_string(), serde_json::json!(value)),
                ("displayName".to_string(), serde_json::json!(option.label)),
                (
                    "description".to_string(),
                    serde_json::json!(option.description),
                ),
            ]);
            if crate::utils::effort::model_supports_effort(&resolved) {
                info.insert("supportsEffort".to_string(), true.into());
                let mut levels = vec!["low", "medium", "high"];
                if crate::utils::effort::model_supports_xhigh_effort(&resolved) {
                    levels.push("xhigh");
                }
                if crate::utils::effort::model_supports_max_effort(&resolved) {
                    levels.push("max");
                }
                info.insert(
                    "supportedEffortLevels".to_string(),
                    serde_json::json!(levels),
                );
            }
            if crate::utils::thinking::model_supports_adaptive_thinking(&resolved) {
                info.insert("supportsAdaptiveThinking".to_string(), true.into());
            }
            // CC `isFastModeSupportedByModel(option.value)`: `null` for the
            // default option, not `'default'`.
            if crate::utils::fast_mode::is_fast_mode_supported_by_model(option.value.as_deref()) {
                info.insert("supportsFastMode".to_string(), true.into());
            }
            if crate::utils::betas::model_supports_auto_mode(&resolved) {
                info.insert("supportsAutoMode".to_string(), true.into());
            }
            info.into()
        })
        .collect()
}

/// Maps to print.ts#handleInitializeRequest's awaited response construction.
/// A4: keep the print executor running while existing sync command/agent
/// readers await plugin promises scheduled on that same executor.
async fn initialize_control_response(
    commands: std::sync::Arc<Vec<crate::commands::Command>>,
) -> Result<serde_json::Value, tokio::task::JoinError> {
    // CC `print.ts:4431` `getAllOutputStyles(getCwd())`. The commands are
    // `runHeadlessStreaming`'s `commands` (`print.ts:867`, `:4453-4460`): the
    // launch's headless table with the MCP commands of its start, never the
    // hot-reloaded one. The agents are the list the session holds
    // (`main.tsx:2948-2955`), reloaded here from the same directory.
    let cwd = crate::utils::cwd::get_cwd();
    tokio::task::spawn_blocking(move || {
        let commands = commands
            .iter()
            .filter(|command| command.user_invocable)
            .map(|command| {
                serde_json::json!({
                    "name": crate::commands::get_command_name(command),
                    "description": crate::commands::format_description_with_source(command),
                    "argumentHint": crate::commands::command_argument_hint(command).unwrap_or_default(),
                })
            })
            .collect::<Vec<_>>();
        let agents =
            crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(&cwd)
                .active_agents
                .into_iter()
                .map(|agent| {
                    serde_json::json!({
                        "name": agent.agent_type,
                        "description": agent.when_to_use,
                        "model": agent.model.filter(|model| model != "inherit"),
                    })
                })
                .collect::<Vec<_>>();
        let settings = crate::utils::settings::get_initial_settings();
        let available_output_styles =
            crate::constants::output_styles::get_all_output_styles_ordered(&cwd)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>();
        serde_json::json!({
            "commands": commands,
            "agents": agents,
            "output_style": settings.output_style.as_deref().unwrap_or(
                crate::constants::output_styles::DEFAULT_OUTPUT_STYLE_NAME
            ),
            "available_output_styles": available_output_styles,
            "models": sdk_model_infos(),
            "account": sdk_account(
                crate::utils::auth::get_account_information(),
                crate::utils::model::providers::get_api_provider().as_str(),
            ),
            "pid": std::process::id(),
        })
    })
    .await
}

fn control_success(request_id: &str, response: Option<serde_json::Value>) {
    let mut payload = serde_json::Map::from_iter([
        (
            "subtype".to_string(),
            serde_json::Value::String("success".to_string()),
        ),
        (
            "request_id".to_string(),
            serde_json::Value::String(request_id.to_string()),
        ),
    ]);
    if let Some(response) = response {
        payload.insert("response".to_string(), response);
    }
    json_line(serde_json::json!({
        "type": "control_response",
        "response": payload,
    }));
}

fn control_error(request_id: &str, error: &str) {
    json_line(serde_json::json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": error,
        }
    }));
}

fn read_prompt(config: &CliConfig) -> Result<String, String> {
    if let Some(prompt) = &config.prompt {
        return Ok(prompt.clone());
    }
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| format!("failed to read stdin: {error}"))?;
    Ok(input)
}

/// How a rejected stream-json line ends.
///
/// CC `processLine` has no error return: the `jsonParse` throw reaches its
/// catch, which prints and `process.exit(1)`s (`cli/structuredIO.ts:457-462`),
/// and the two explicit branches take the same destiny through
/// `exitWithMessage` (`:444`, `:452`); an unknown `type`, by contrast, is
/// logged and dropped (`:436-441`). The port's parser stays a pure function so
/// both destinies are testable, so the destiny travels with the error instead
/// of being taken inside the parser.
///
/// Only the `jsonParse` branch is classified so far. Everything else keeps the
/// pre-existing [`StreamInputError::Reported`] destiny — that is NOT a claim
/// that CC reports them; it is the port's current behaviour, left alone
/// because each of the other branches lands on a different CC line and they
/// were not audited in this cut.
#[derive(Clone, Debug, PartialEq)]
enum StreamInputError {
    /// CC `cli/structuredIO.ts:457-462` — `console.error(...)` then
    /// `process.exit(1)`. The session does not survive the line.
    Fatal(String),
    /// The port's own arm: an `input_error` result, and reading continues
    /// (`run_stream_json`'s `Err` branch).
    Reported(String),
}

impl From<StreamInputError> for String {
    fn from(error: StreamInputError) -> Self {
        match error {
            StreamInputError::Fatal(message) | StreamInputError::Reported(message) => message,
        }
    }
}

/// Maps to: CC `cli/structuredIO.ts:222-253` — the SPLITTING half of `read()`,
/// which sits with the `processLine` port rather than in
/// [`crate::cli::structured_io`] for the same reason
/// [`parse_stream_json_line`] does.
///
/// CC accumulates arrivals into `content` and cuts at `content.indexOf('\n')`,
/// taking `content.slice(0, newline)` (`:228-231`). The byte BEFORE the
/// newline is never examined, so on a CRLF stream the line handed to
/// `processLine` still ends in `\r`; an unterminated remainder left when the
/// stream closes is processed as one final line (`:248-253`).
///
/// `BufRead::lines()`, which this replaced, cannot express that — it pops a
/// trailing `\r` along with the `\n`. The difference is load-bearing at
/// exactly one place, `processLine`'s falsiness short-circuit (`:337-339`):
/// under CRLF a blank line reaches CC as `"\r"`, which is TRUTHY, so it goes
/// on to `jsonParse`, throws, and the catch exits 1 (`:457-462`). Stripped to
/// `""` it was silently skipped instead, so #190's `""`-only short-circuit
/// held for LF and could not hold for CRLF until the splitter matched. Every
/// other line was also missing a trailing `\r`, but there the divergence is
/// invisible: `\r` is JSON whitespace, so `jsonParse` accepts it either way.
///
/// Reachability is not hypothetical. CC hands `process.stdin` to `StructuredIO`
/// raw for `--input-format stream-json` (`main.tsx:1192-1193`), and neither
/// Node nor Rust translates line endings on a pipe, so whatever the writer
/// emits arrives verbatim. Text-mode writers emit CRLF by default on Windows:
/// .NET/PowerShell `WriteLine` uses `Environment.NewLine`, and Python's
/// `subprocess` text-mode stdin translates `\n` to `os.linesep`. A CRLF file
/// piped in (`type input.jsonl | …`, or a `core.autocrlf` checkout `cat`ted on
/// any platform) is the same stream.
fn next_stream_json_line(reader: &mut impl std::io::BufRead) -> Option<std::io::Result<String>> {
    let mut buffer = Vec::new();
    match reader.read_until(b'\n', &mut buffer) {
        // Nothing buffered at EOF: CC's `for await` completes and the trailing
        // `if (content)` is false (`:248`), so there is no final line.
        Ok(0) => None,
        Ok(_) => {
            // CC `:230-231` — `slice(0, newline)` drops the `\n` and NOTHING
            // else; `:248` hands an unterminated tail over untouched.
            if buffer.last() == Some(&b'\n') {
                buffer.pop();
            }
            // Undecodable input keeps the destiny it already had (an
            // `io::Error` the caller reports as one bad line, reading
            // continues). CC differs here and is not followed: `content +=
            // block` stringifies each Buffer chunk lossily, so it would splice
            // in U+FFFD and let `jsonParse` decide. That is part of `read()`'s
            // buffering, not its splitting, and is not ported.
            Some(
                String::from_utf8(buffer)
                    .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
            )
        }
        Err(error) => Some(Err(error)),
    }
}

/// Maps to: CC `cli/structuredIO.ts:333-463#processLine`, blended with
/// `cli/print.ts:4893#loadInitialMessages`' message→history conversion (see
/// MODULE_MAP row 64 — the blend is why this stayed in `print.rs` through the
/// #180 relocation).
fn parse_stream_json_line(
    line: &str,
    line_number: usize,
) -> Result<StructuredInput, StreamInputError> {
    // CC `:336-339` — `if (!line) return undefined`. JS falsiness here is
    // EXACTLY the empty string: `"   "` is truthy, so it goes on to `jsonParse`
    // and throws. `line.trim().is_empty()` widened that to every all-whitespace
    // line and coerced it into a manufactured user turn, so a malformed line
    // was swallowed at the SDK trust boundary instead of rejected (#157).
    //
    // The empty-text user turn IS CC's `undefined` for both consumers: the
    // stdin reader only queues a user for `!user.is_empty_prompt()`, and
    // `run_stream_json`'s loop `continue`s on it. Nothing is manufactured
    // downstream; `StructuredInput` simply has no `Skip` variant for it to be.
    if line.is_empty() {
        return Ok(StructuredInput::User(UserInput {
            text: String::new(),
            blocks: None,
            uuid: None,
            timestamp: None,
            message: serde_json::Value::Null,
            priority: crate::utils::message_queue_manager::QueuePriority::Next,
        }));
    }
    // CC `:341` `jsonParse(line)` — the one failure inside `processLine`'s
    // `try` that this port classifies, and the one the whitespace line lands on.
    let value = crate::utils::json::parse_json_value(line).map_err(|error| {
        // CC `:459` prints the offending LINE, not its index.
        StreamInputError::Fatal(format!(
            "Error parsing streaming input line: {line}: {error}"
        ))
    })?;
    parse_stream_json_value(&value, line_number).map_err(StreamInputError::Reported)
}

/// `processLine`'s post-`jsonParse` type dispatch (CC `:344-456`).
fn parse_stream_json_value(
    value: &serde_json::Value,
    line_number: usize,
) -> Result<StructuredInput, String> {
    match value.get("type").and_then(serde_json::Value::as_str) {
        Some("keep_alive") => Ok(StructuredInput::KeepAlive),
        Some("update_environment_variables") => {
            let variables = value
                .get("variables")
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| {
                    format!("stream-json line {line_number} has no environment variables")
                })?
                .iter()
                .map(|(key, value)| {
                    value
                        .as_str()
                        .map(|value| (key.clone(), value.to_string()))
                        .ok_or_else(|| {
                            format!(
                                "stream-json line {line_number} environment variable `{key}` is not a string"
                            )
                        })
                })
                .collect::<Result<indexmap::IndexMap<_, _>, _>>()?;
            Ok(StructuredInput::EnvironmentUpdate(variables))
        }
        Some("control_cancel_request") => {
            let request_id = value
                .get("request_id")
                .and_then(serde_json::Value::as_str)
                .filter(|request_id| !request_id.is_empty())
                .ok_or_else(|| {
                    format!("stream-json line {line_number} has no cancellation request_id")
                })?;
            Ok(StructuredInput::ControlCancel(request_id.to_string()))
        }
        Some("control_request") => {
            let request_id = value
                .get("request_id")
                .and_then(serde_json::Value::as_str)
                .filter(|request_id| !request_id.is_empty())
                .ok_or_else(|| {
                    format!("stream-json line {line_number} has no control request_id")
                })?;
            let request = value
                .get("request")
                .filter(|request| request.is_object())
                .ok_or_else(|| format!("stream-json line {line_number} has no control request"))?;
            if request
                .get("subtype")
                .and_then(serde_json::Value::as_str)
                .is_none()
            {
                return Err(format!(
                    "stream-json line {line_number} control request has no subtype"
                ));
            }
            Ok(StructuredInput::Control(
                ControlInput {
                    request_id: request_id.to_string(),
                    request: request.clone(),
                },
                line_event_id(value),
            ))
        }
        Some("control_response") => {
            let payload = value
                .get("response")
                .filter(|response| response.is_object())
                .ok_or_else(|| format!("stream-json line {line_number} has no control response"))?;
            let request_id = payload
                .get("request_id")
                .and_then(serde_json::Value::as_str)
                .filter(|request_id| !request_id.is_empty())
                .ok_or_else(|| {
                    format!("stream-json line {line_number} control response has no request_id")
                })?;
            let subtype = payload
                .get("subtype")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    format!("stream-json line {line_number} control response has no subtype")
                })?;
            Ok(StructuredInput::ControlResponse(
                ControlResponseInput {
                    request_id: request_id.to_string(),
                    subtype: subtype.to_string(),
                    response: payload.get("response").cloned(),
                    error: payload
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                },
                line_event_id(value),
            ))
        }
        Some("assistant") => parse_stream_assistant_history(value, line_number)
            .map(|message| StructuredInput::History(message, value.clone())),
        Some("system") => Ok(crate::utils::conversation::into_typed_messages(
            crate::utils::messages::mappers::to_internal_messages(std::slice::from_ref(value)),
        )
        .into_iter()
        .next()
        .map(|message| StructuredInput::History(message, value.clone()))
        .unwrap_or_else(|| StructuredInput::UnmappedSystem(line_event_id(value)))),
        Some("user") | None => parse_stream_user_content(value, line_number).map(|text| {
            use crate::utils::message_queue_manager::QueuePriority;
            StructuredInput::User(UserInput {
                text,
                blocks: value
                    .pointer("/message/content")
                    .or_else(|| value.get("content"))
                    .and_then(serde_json::Value::as_array)
                    .cloned(),
                uuid: value
                    .get("uuid")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                timestamp: value.get("timestamp").cloned(),
                message: value
                    .get("message")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                priority: match value.get("priority").and_then(serde_json::Value::as_str) {
                    Some("now") => QueuePriority::Now,
                    Some("later") => QueuePriority::Later,
                    _ => QueuePriority::Next,
                },
            })
        }),
        Some(kind) => Err(format!(
            "stream-json line {line_number} has unsupported message type `{kind}`"
        )),
    }
}

fn parse_stream_user_content(
    value: &serde_json::Value,
    line_number: usize,
) -> Result<String, String> {
    let content = value
        .pointer("/message/content")
        .or_else(|| value.get("content"))
        .ok_or_else(|| format!("stream-json line {line_number} has no message content"))?;
    // Blocks of any type are queued as sent (`print.ts:4102-4109`), a
    // `tool_result` among them — CC takes only assistant and system lines in
    // as history (`:4042-4051`); the text is their text blocks'.
    match content {
        serde_json::Value::String(value) => Ok(value.clone()),
        serde_json::Value::Array(blocks) => Ok(blocks
            .iter()
            .filter(|block| block.get("type").and_then(serde_json::Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")),
        _ => Err(format!(
            "stream-json line {line_number} has invalid content"
        )),
    }
}

/// Maps to CC `cli/print.ts:4042-4052`: history replay delegates to the
/// canonical SDK mapper. Validation stays at the structured input boundary;
/// raw-to-typed field conversion reuses the existing conversation adapter.
fn parse_stream_assistant_history(
    value: &serde_json::Value,
    line_number: usize,
) -> Result<Message, String> {
    let envelope = value
        .get("message")
        .filter(|message| message.is_object())
        .ok_or_else(|| format!("stream-json line {line_number} has no assistant message"))?;
    envelope
        .get("content")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| format!("stream-json line {line_number} has no assistant content"))?;
    crate::utils::conversation::into_typed_messages(
        crate::utils::messages::mappers::to_internal_messages(std::slice::from_ref(value)),
    )
    .into_iter()
    .next()
    .ok_or_else(|| format!("stream-json line {line_number} has no assistant message"))
}

/// CC parses `options.jsonSchema` with a bare `jsonParse` (main.tsx:2776) —
/// a JSON syntax error throws (our `fail` here is the equivalent), but no
/// shape or schema validation happens at the CLI boundary: an invalid schema
/// only manifests as a silently absent StructuredOutput tool at creation
/// time (main.tsx:2781-2801, telemetry-only failure branch).
fn parse_schema(raw: Option<&str>) -> Result<Option<serde_json::Value>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let schema: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| format!("invalid --json-schema JSON: {error}"))?;
    Ok(Some(schema))
}

fn validate_headless_options(
    config: &CliConfig,
    output_format: &str,
    input_format: &str,
) -> Result<(), String> {
    crate::main::validate_session_id_option(config)?;
    if config.include_partial_messages && (!config.print || output_format != "stream-json") {
        return Err(
            "--include-partial-messages requires --print and --output-format=stream-json"
                .to_string(),
        );
    }
    if config.replay_user_messages
        && (input_format != "stream-json" || output_format != "stream-json")
    {
        return Err(
            "--replay-user-messages requires both --input-format=stream-json and --output-format=stream-json"
                .to_string(),
        );
    }
    // CC `main.tsx:1440-1475` argParsers. `--max-turns` is a bare
    // `.argParser(Number)` with no check.
    if let Some(value) = config.max_budget_usd.as_deref() {
        let amount = crate::utils::string_utils::js_string_to_number(value);
        if amount.is_nan() || amount <= 0.0 {
            return Err("--max-budget-usd must be a positive number greater than 0".to_string());
        }
    }
    if let Some(value) = config.task_budget.as_deref() {
        let tokens = crate::utils::string_utils::js_string_to_number(value);
        // `isNaN(tokens) || tokens <= 0 || !Number.isInteger(tokens)`.
        if tokens.is_nan() || tokens <= 0.0 || !tokens.is_finite() || tokens.fract() != 0.0 {
            return Err("--task-budget must be a positive integer".to_string());
        }
    }
    // Maps to CC `main.tsx:2099`: `fallbackModel && options.model &&
    // fallbackModel === options.model`, the flags as given.
    if let (Some(fallback), Some(model)) = (
        config
            .fallback_model
            .as_deref()
            .filter(|model| !model.is_empty()),
        config.model.as_deref().filter(|model| !model.is_empty()),
    ) {
        if fallback == model {
            return Err(
                "Fallback model cannot be the same as the main model. Please specify a different model for --fallback-model."
                    .to_string(),
            );
        }
    }
    Ok(())
}

fn effective_output_format(config: &CliConfig) -> String {
    if config.stream_json {
        "stream-json".to_string()
    } else {
        config
            .output_format
            .clone()
            .unwrap_or_else(|| "text".to_string())
    }
}

/// One NDJSON line to stdout, as `StructuredIO.write` writes it
/// (`cli/structuredIO.ts:465-467`): `ndjsonSafeStringify`, which escapes
/// U+2028/U+2029 so a receiver splitting on JavaScript line terminators
/// cannot cut the line (`cli/ndjsonSafeStringify.ts`). Every stream-json
/// message, control request and response goes this way;
/// [`crate::cli::structured_io`] borrows it — including as the production
/// `SdkControlBridge::emit`. The final json output and `emitLoadError` write
/// plain `jsonStringify` instead: [`stdout_json_line`].
pub(super) fn json_line(value: serde_json::Value) {
    write_stdout_line(&ndjson_safe_stringify(&value));
}

/// `ndjsonSafeStringify` (`cli/ndjsonSafeStringify.ts`).
fn ndjson_safe_stringify(value: &serde_json::Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_default()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// `writeToStdout(jsonStringify(…) + '\n')` (`cli/print.ts:923`/`:926`,
/// `:4862`): no line-terminator escaping.
fn stdout_json_line(value: serde_json::Value) {
    write_stdout_line(&serde_json::to_string(&value).unwrap_or_default());
}

fn write_stdout_line(line: &str) {
    use std::io::Write;
    #[cfg(test)]
    if let Some(lines) = STDOUT_LINES_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        let _ = lines.try_send(line.to_string());
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

/// Where [`write_stdout_line`] sends its lines once a test has asked for them
/// ([`capture_stdout_lines_for_test`]), so the test reads them as they come —
/// those a detached task writes included. Process-wide, which only nextest's
/// process per test makes safe.
#[cfg(test)]
static STDOUT_LINES_FOR_TEST: std::sync::Mutex<Option<async_channel::Sender<String>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn capture_stdout_lines_for_test() -> async_channel::Receiver<String> {
    let (sender, receiver) = async_channel::unbounded();
    *STDOUT_LINES_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender);
    receiver
}

fn fail(message: &str) -> i32 {
    eprintln!("Error: {message}");
    1
}

#[cfg(test)]
mod mcp_server_status_tests {
    use super::*;
    use crate::services::mcp::types::{
        ConfigScope, McpServerConnection, McpServerConnectionType, ScopedMcpServerConfig, Transport,
    };

    fn config(transport: Transport) -> ScopedMcpServerConfig {
        ScopedMcpServerConfig {
            name: None,
            scope: ConfigScope::Project,
            transport,
            command: Some("run-docs".to_string()),
            args: vec!["--verbose".to_string()],
            env: Default::default(),
            url: Some("https://example.test/mcp".to_string()),
            headers: Default::default(),
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: Some("proxy-1".to_string()),
            plugin_source: None,
        }
    }

    /// A `status` record: a connected one reports server version `1.2.3`, a
    /// failed one the error `boom`.
    fn server(
        name: &str,
        status: McpServerConnectionType,
        transport: Transport,
    ) -> McpServerConnection {
        let config = config(transport);
        match status {
            McpServerConnectionType::Connected => {
                let mut server = McpServerConnection::connected_for_test(name, config);
                if let McpServerConnection::Connected(connected) = &mut server {
                    connected.server_info = Some(rmcp::model::Implementation::new(name, "1.2.3"));
                }
                server
            }
            McpServerConnectionType::Failed => {
                McpServerConnection::failed(name, config, Some("boom".to_string()))
            }
            McpServerConnectionType::NeedsAuth => McpServerConnection::needs_auth(name, config),
            McpServerConnectionType::Pending => McpServerConnection::pending(name, config),
            McpServerConnectionType::Disabled => McpServerConnection::disabled(name, config),
        }
    }

    /// The server's connection attempt with its one read-only `search` tool.
    fn attempt(
        server: McpServerConnection,
        description: Option<&str>,
    ) -> crate::services::mcp::client::McpConnectionDiscovery {
        let tool = crate::services::mcp::client::mcp_tool_for_test(
            server.name(),
            serde_json::json!({
                "name": "search",
                "description": description,
                "inputSchema": {"type": "object"},
                "annotations": {"readOnlyHint": true}
            }),
        );
        let mut attempt = crate::services::mcp::client::McpConnectionDiscovery::from(server);
        attempt.tools = vec![tool];
        attempt
    }

    #[test]
    fn headless_connection_callbacks_match_official_pending_order_and_first_capabilities() {
        let mut state = crate::state::app_state_store::McpState {
            clients: vec![
                server("z-slow", McpServerConnectionType::Pending, Transport::Stdio),
                server("a-fast", McpServerConnectionType::Pending, Transport::Stdio),
            ],
            ..Default::default()
        };
        let fast = server(
            "a-fast",
            McpServerConnectionType::Connected,
            Transport::Stdio,
        );
        apply_headless_mcp_connection_attempt(&mut state, attempt(fast.clone(), Some("first")));
        assert_eq!(
            state.clients[0].connection_type(),
            McpServerConnectionType::Pending
        );
        assert_eq!(
            state.clients[1].connection_type(),
            McpServerConnectionType::Connected
        );
        let fast_name = state.tools[0].name.clone();
        apply_headless_mcp_connection_attempt(
            &mut state,
            attempt(
                server(
                    "z-slow",
                    McpServerConnectionType::Connected,
                    Transport::Stdio,
                ),
                None,
            ),
        );
        assert_eq!(
            state
                .clients
                .iter()
                .map(|server| server.name())
                .collect::<Vec<_>>(),
            ["z-slow", "a-fast"]
        );
        assert_eq!(state.tools.len(), 2);
        assert_eq!(
            state.tools[0].name, fast_name,
            "tools follow completion callbacks, clients retain pending positions"
        );
        apply_headless_mcp_connection_attempt(&mut state, attempt(fast, Some("later")));
        assert_eq!(state.tools.len(), 2);
        assert_eq!(
            state.tools[0].description, "first",
            "source uniqBy keeps the first tool with each name"
        );
    }

    #[test]
    fn headless_callback_consumes_supplied_tools_and_ignores_resource_map() {
        let mut state = crate::state::app_state_store::McpState::default();
        let mut callback = crate::services::mcp::client::McpConnectionDiscovery::from(server(
            "a",
            McpServerConnectionType::Connected,
            Transport::Stdio,
        ));
        let mut helper = crate::tools::list_mcp_resources_tool::list_mcp_resources_tool_schema();
        helper.description = "first helper".into();
        callback.tools = vec![helper.clone()];
        callback.resources = Some(vec![crate::services::mcp::types::ServerResource {
            server: "a".into(),
            uri: "a://resource".into(),
            name: "resource".into(),
            description: None,
            mime_type: None,
        }]);
        apply_headless_mcp_connection_attempt(&mut state, callback.clone());
        helper.description = "later helper".into();
        callback.tools = vec![helper];
        apply_headless_mcp_connection_attempt(&mut state, callback);
        assert_eq!(state.tools.len(), 1);
        assert_eq!(state.tools[0].description, "first helper");
        assert!(
            state.resources.is_empty(),
            "main.tsx connectMcpBatch does not consume resources"
        );
    }

    fn statuses(servers: Vec<McpServerConnection>) -> Vec<serde_json::Value> {
        // Each server's attempt goes through the connection flush, which
        // writes `mcp.tools`. Every status gets the tool, including ones CC
        // never fetches tools for, so the connected-only gate in
        // `build_mcp_server_statuses` is what the failed-server test checks.
        let mut state = crate::state::app_state_store::McpState::default();
        for server in servers {
            crate::services::mcp::use_manage_mcp_connections::apply_mcp_server_update(
                &mut state,
                attempt(server, None),
            );
        }
        build_mcp_server_statuses(&state)
    }

    /// Maps to: CC `print.ts:1689-1698` — connected servers carry `serverInfo`
    /// and `tools`, and `:1655-1665`'s `|| undefined` means a FALSE annotation
    /// is absent rather than `false`.
    #[test]
    fn connected_server_carries_server_info_and_only_true_annotations() {
        let out = statuses(vec![server(
            "docs",
            McpServerConnectionType::Connected,
            Transport::Stdio,
        )]);

        assert_eq!(out[0]["name"], "docs");
        assert_eq!(out[0]["status"], "connected");
        // `connection.serverInfo`, the server's whole implementation object.
        assert_eq!(
            out[0]["serverInfo"],
            serde_json::json!({"name": "docs", "version": "1.2.3"})
        );
        // `tool.mcpInfo?.toolName ?? tool.name`: the server's own name, not
        // the prefixed `mcp__docs__search`.
        assert_eq!(out[0]["tools"][0]["name"], "search");
        let annotations = &out[0]["tools"][0]["annotations"];
        assert_eq!(annotations["readOnly"], true);
        assert!(
            annotations.get("destructive").is_none(),
            "a false hint must be absent, not false (CC `|| undefined`)"
        );
        assert!(annotations.get("openWorld").is_none());
        // CC `:1693` — error is failed-only.
        assert!(out[0].get("error").is_none());
    }

    /// Maps to: CC `:1691-1693` — `serverInfo` is connected-only and `error`
    /// is failed-only; a failed server also reports no tools (`:1656`).
    #[test]
    fn failed_server_reports_error_and_no_tools_or_server_info() {
        let out = statuses(vec![server(
            "docs",
            McpServerConnectionType::Failed,
            Transport::Stdio,
        )]);

        assert_eq!(out[0]["status"], "failed");
        assert_eq!(out[0]["error"], "boom");
        assert!(out[0].get("serverInfo").is_none());
        assert!(out[0].get("tools").is_none());
        // CC `:1694` — every record has a config, so `scope` is always there.
        assert_eq!(out[0]["scope"], "project");
    }

    /// Maps to: CC `:3194-3204` and `:3285-3295` — what a reconnect that did
    /// not end connected reports.
    #[test]
    fn reconnect_errors_match_official_control_responses() {
        let config = config(Transport::Stdio);
        assert_eq!(
            mcp_reconnect_error(&McpServerConnection::connected_for_test(
                "docs",
                config.clone()
            )),
            None
        );
        assert_eq!(
            mcp_reconnect_error(&McpServerConnection::failed(
                "docs",
                config.clone(),
                Some("boom".to_string())
            ))
            .as_deref(),
            Some("boom")
        );
        assert_eq!(
            mcp_reconnect_error(&McpServerConnection::failed("docs", config.clone(), None))
                .as_deref(),
            Some("Connection failed")
        );
        assert_eq!(
            mcp_reconnect_error(&McpServerConnection::needs_auth("docs", config.clone()))
                .as_deref(),
            Some("Server status: needs-auth")
        );
        assert_eq!(
            mcp_reconnect_error(&McpServerConnection::pending("docs", config)).as_deref(),
            Some("Server status: pending")
        );
    }

    /// Maps to: CC `print.ts:3154-3175` — the reconnect/toggle `setAppState`
    /// updates one server in place over `prev.mcp`. What another writer put
    /// into the state (here the `other` server and its tool) stays; the
    /// server's client is replaced but an unknown one is not added; an empty
    /// resource list removes the server's key (`omit`).
    #[test]
    fn the_mcp_control_set_app_state_updates_one_server_over_the_current_state() {
        use crate::services::mcp::client::{McpConnectionDiscovery, mcp_tool_for_test};
        let tool = |server: &str, name: &str| {
            mcp_tool_for_test(
                server,
                serde_json::json!({"name": name, "inputSchema": {"type": "object"}}),
            )
        };
        let resource = |server: &str| crate::services::mcp::types::ServerResource {
            server: server.to_string(),
            uri: format!("{server}://note"),
            name: "note".to_string(),
            description: None,
            mime_type: None,
        };
        let mut state = crate::state::app_state_store::AppState::default();
        state.mcp = std::sync::Arc::new(crate::state::app_state_store::McpState {
            plugin_reconnect_key: 3,
            clients: vec![
                McpServerConnection::needs_auth("docs", config(Transport::Stdio)),
                McpServerConnection::connected_for_test("other", config(Transport::Stdio)),
            ],
            tools: vec![tool("docs", "authenticate"), tool("other", "lookup")],
            commands: Vec::new(),
            resources: std::collections::BTreeMap::from([
                ("docs".to_string(), vec![resource("docs")]),
                ("other".to_string(), vec![resource("other")]),
            ]),
        });

        set_app_state_mcp_server(
            &mut state,
            "docs",
            &McpConnectionDiscovery {
                server: McpServerConnection::connected_for_test("docs", config(Transport::Stdio)),
                tools: vec![tool("docs", "search")],
                commands: Vec::new(),
                resources: Some(Vec::new()),
            },
        );
        let names = |state: &crate::state::app_state_store::AppState| {
            state
                .mcp
                .tools
                .iter()
                .map(|tool| tool.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(state.mcp.plugin_reconnect_key, 3);
        assert_eq!(state.mcp.clients.len(), 2);
        assert_eq!(state.mcp.clients[0].connection_type().as_str(), "connected");
        assert_eq!(state.mcp.clients[1].name(), "other");
        assert_eq!(names(&state), ["mcp__other__lookup", "mcp__docs__search"]);
        assert_eq!(
            state.mcp.resources.keys().cloned().collect::<Vec<_>>(),
            ["other"]
        );

        // A server the state has no client for: its tools arrive, its client
        // does not (`clients.map` only replaces).
        set_app_state_mcp_server(
            &mut state,
            "ghost",
            &McpConnectionDiscovery {
                server: McpServerConnection::connected_for_test("ghost", config(Transport::Stdio)),
                tools: vec![tool("ghost", "haunt")],
                commands: Vec::new(),
                resources: None,
            },
        );
        assert_eq!(state.mcp.clients.len(), 2);
        assert!(names(&state).contains(&"mcp__ghost__haunt".to_string()));
    }

    /// Maps to: CC `:1628-1651` — three config shapes, and anything else
    /// leaves `config` undefined.
    #[test]
    fn config_projection_matches_the_official_three_shapes() {
        let http = statuses(vec![server(
            "a",
            McpServerConnectionType::Connected,
            Transport::Http,
        )]);
        assert_eq!(http[0]["config"]["type"], "http");
        assert_eq!(http[0]["config"]["url"], "https://example.test/mcp");
        assert!(http[0]["config"].get("command").is_none());

        let proxy = statuses(vec![server(
            "b",
            McpServerConnectionType::Connected,
            Transport::ClaudeAiProxy,
        )]);
        assert_eq!(proxy[0]["config"]["type"], "claudeai-proxy");
        assert_eq!(proxy[0]["config"]["id"], "proxy-1");

        let stdio = statuses(vec![server(
            "c",
            McpServerConnectionType::Connected,
            Transport::Stdio,
        )]);
        assert_eq!(stdio[0]["config"]["type"], "stdio");
        assert_eq!(stdio[0]["config"]["command"], "run-docs");
        assert_eq!(stdio[0]["config"]["args"][0], "--verbose");

        // ws/sdk have no branch upstream, so `config` stays absent.
        let ws = statuses(vec![server(
            "d",
            McpServerConnectionType::Connected,
            Transport::Ws,
        )]);
        assert!(ws[0].get("config").is_none());
        // `scope` comes off the config regardless of transport (CC `:1694`).
        assert_eq!(ws[0]["scope"], "project");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, FeatureOverrideGuard, IsolatedModelOptions,
        TEST_ENV_LOCK, audience_tests,
    };

    /// `print.ts:4917-4943`: the resumed session's mode is matched only under
    /// the COORDINATOR_MODE build feature, off in the production build
    /// (`build.ts:115`): there a coordinator session's mode is left alone.
    #[test]
    fn a_print_resume_switches_coordinator_mode_only_under_the_build_feature() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let _coordinator = EnvVarGuard::unset("CLAUDE_CODE_COORDINATOR_MODE");
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let resume = || {
            let loaded = crate::utils::conversation_recovery::load_conversation_for_resume(
                Some(crate::utils::conversation_recovery::ResumeSource::Log(
                    crate::types::logs::LogOption {
                        session_id: Some("print-coordinator-session".to_string()),
                        messages: vec![serde_json::json!({
                            "type": "user",
                            "timestamp": "2026-07-12T00:00:00.000Z",
                            "message": {"role": "user", "content": "resume me"}
                        })],
                        mode: Some("coordinator".to_string()),
                        ..crate::types::logs::LogOption::default()
                    },
                )),
                None,
            )
            .unwrap();
            let _ = resumed_seed(&CliConfig::default(), loaded);
            crate::utils::process_env::var("CLAUDE_CODE_COORDINATOR_MODE").is_some()
        };

        let production = resume();
        let dev = {
            let _feature = FeatureOverrideGuard::set(
                crate::utils::feature_flags::FeatureFlag::CoordinatorMode,
                true,
            );
            resume()
        };

        crate::utils::session_storage::clear_session_metadata();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        assert!(!production, "the production build left the mode alone");
        assert!(
            dev,
            "with the feature on the resume entered coordinator mode"
        );
    }

    /// CC `main.tsx:3683-3689`: with the policy's forceLoginOrgUUID set and
    /// a token the closed OAuth gate keeps from being checked, the headless
    /// organization check fails with its message; without the policy
    /// setting it passes. The gate is pinned closed: open, the check would
    /// send the token to the real profile endpoint.
    #[test]
    fn the_headless_org_check_fails_closed_under_the_policy() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let managed = crate::utils::node_os::tmpdir()
            .join(format!("cometix-print-org-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&managed).unwrap();
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "env-token");
        let _socket = EnvVarGuard::unset("ANTHROPIC_UNIX_SOCKET");
        // Bare mode reads no tokens, which would pass the check.
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        assert_eq!(runtime.block_on(headless_org_validation_failure()), None);

        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"forceLoginOrgUUID":"org-required"}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        let message = runtime.block_on(headless_org_validation_failure()).unwrap();
        assert!(
            message.starts_with("Unable to verify organization"),
            "{message}"
        );
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(&managed);
    }

    /// The next control response written to stdout, whichever task wrote it.
    async fn next_control_response(lines: &async_channel::Receiver<String>) -> serde_json::Value {
        loop {
            let line = lines.recv().await.expect("stdout capture");
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            if value["type"] == "control_response" {
                return value["response"].clone();
            }
        }
    }

    fn oauth_control(request_id: &str, request: serde_json::Value) -> ControlInput {
        ControlInput {
            request_id: request_id.to_string(),
            request,
        }
    }

    /// The `tengu_oauth_*` events logged so far, in order.
    fn oauth_events() -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name.starts_with("tengu_oauth"))
            .collect()
    }

    /// CC `print.ts:3514-3607`: a flow whose listener does not start (the
    /// closed gate refuses the bind) fails before handing over the URLs, so
    /// the race answers with its error, after the flow's `.finally` emptied
    /// the slot; a callback then finds no flow (`:3611-3616`).
    #[test]
    fn claude_authenticate_answers_a_flow_that_fails_before_its_urls() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let lines = capture_stdout_lines_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let slot = ClaudeOAuthSlot::default();
        runtime.block_on(async {
            claude_authenticate(
                &oauth_control("auth", serde_json::json!({"subtype": "claude_authenticate"})),
                &slot,
            )
            .await;
            assert_eq!(
                next_control_response(&lines).await,
                serde_json::json!({
                    "subtype": "error",
                    "request_id": "auth",
                    "error": crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE,
                })
            );
            assert!(lock_claude_oauth(&slot).is_none());
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "callback",
                    serde_json::json!({
                        "subtype": "claude_oauth_callback",
                        "authorizationCode": "code",
                        "state": "state",
                    }),
                ),
                "claude_oauth_callback",
                &slot,
            );
            assert_eq!(
                next_control_response(&lines).await,
                serde_json::json!({
                    "subtype": "error",
                    "request_id": "callback",
                    "error": "No active claude_authenticate flow",
                })
            );
        });
        assert_eq!(
            oauth_events(),
            [(
                "tengu_oauth_flow_start".to_string(),
                serde_json::json!({"loginWithClaudeAi": true})
            )]
        );
    }

    /// CC `print.ts:3514-3650`: with a listener running, both URLs come back
    /// (the automatic one redirecting to its localhost port). A wait sent
    /// before the callback and the callback itself are answered once the
    /// flow settles — here with the exchange the closed gate refuses, the
    /// pasted code in its body — and the flow's `.finally` has emptied the
    /// slot by then. `loginWithClaudeAi` goes as sent: `""` is not nullish,
    /// so the event carries it, and falsy, so the Console authorizes.
    #[test]
    fn claude_authenticate_hands_back_both_urls_and_answers_the_callback() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        // The production OAuth endpoints.
        let _local = EnvVarGuard::unset("USE_LOCAL_OAUTH");
        let _staging = EnvVarGuard::unset("USE_STAGING_OAUTH");
        let _custom = EnvVarGuard::unset("CLAUDE_CODE_CUSTOM_OAUTH_URL");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        crate::services::oauth::queue_listener_socket_for_test(socket);
        let lines = capture_stdout_lines_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let slot = ClaudeOAuthSlot::default();
        runtime.block_on(async {
            claude_authenticate(
                &oauth_control(
                    "auth",
                    serde_json::json!({"subtype": "claude_authenticate", "loginWithClaudeAi": ""}),
                ),
                &slot,
            )
            .await;
            let response = next_control_response(&lines).await;
            assert_eq!(response["subtype"], "success", "{response}");
            assert_eq!(response["request_id"], "auth");
            let manual_url = response["response"]["manualUrl"].as_str().unwrap();
            let automatic_url = response["response"]["automaticUrl"].as_str().unwrap();
            for url in [manual_url, automatic_url] {
                assert!(
                    url.starts_with("https://platform.claude.com/oauth/authorize?"),
                    "{url}"
                );
            }
            assert!(
                manual_url.contains("redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback"),
                "{manual_url}"
            );
            assert!(
                automatic_url.contains(&format!(
                    "redirect_uri=http%3A%2F%2Flocalhost%3A{port}%2Fcallback"
                )),
                "{automatic_url}"
            );
            assert!(lock_claude_oauth(&slot).is_some());

            claude_oauth_callback_or_wait(
                &oauth_control(
                    "wait",
                    serde_json::json!({"subtype": "claude_oauth_wait_for_completion"}),
                ),
                "claude_oauth_wait_for_completion",
                &slot,
            );
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "callback",
                    serde_json::json!({
                        "subtype": "claude_oauth_callback",
                        "authorizationCode": "pasted-code",
                        "state": "pasted-state",
                    }),
                ),
                "claude_oauth_callback",
                &slot,
            );
            let mut answered = vec![
                next_control_response(&lines).await,
                next_control_response(&lines).await,
            ];
            answered.sort_by_key(|response| response["request_id"].to_string());
            for (response, request_id) in answered.iter().zip(["callback", "wait"]) {
                assert_eq!(
                    response,
                    &serde_json::json!({
                        "subtype": "error",
                        "request_id": request_id,
                        "error": crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE,
                    })
                );
            }
            assert!(lock_claude_oauth(&slot).is_none());
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "late",
                    serde_json::json!({"subtype": "claude_oauth_wait_for_completion"}),
                ),
                "claude_oauth_wait_for_completion",
                &slot,
            );
            assert_eq!(
                next_control_response(&lines).await,
                serde_json::json!({
                    "subtype": "error",
                    "request_id": "late",
                    "error": "No active claude_authenticate flow",
                })
            );
        });
        let body = crate::services::oauth::client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["code"], "pasted-code");
        assert_eq!(
            oauth_events(),
            [
                (
                    "tengu_oauth_flow_start".to_string(),
                    serde_json::json!({"loginWithClaudeAi": ""})
                ),
                (
                    "tengu_oauth_auth_code_received".to_string(),
                    serde_json::json!({"automatic": false})
                ),
            ]
        );
    }

    /// CC `print.ts:3514-3650`, the gate open against the loopback stand-in:
    /// the pasted code is exchanged against the manual redirect it was
    /// issued for, the tokens installed, and both the wait sent before the
    /// callback and the callback are answered with the account —
    /// `getAccountInformation()` of the new claude.ai login.
    #[test]
    fn claude_authenticate_logs_in_and_answers_with_the_account() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let lines = capture_stdout_lines_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let slot = ClaudeOAuthSlot::default();
        runtime.block_on(async {
            claude_authenticate(
                &oauth_control(
                    "auth",
                    serde_json::json!({"subtype": "claude_authenticate"}),
                ),
                &slot,
            )
            .await;
            assert_eq!(next_control_response(&lines).await["subtype"], "success");
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "wait",
                    serde_json::json!({"subtype": "claude_oauth_wait_for_completion"}),
                ),
                "claude_oauth_wait_for_completion",
                &slot,
            );
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "callback",
                    serde_json::json!({
                        "subtype": "claude_oauth_callback",
                        "authorizationCode": "pasted-code",
                        "state": "pasted-state",
                    }),
                ),
                "claude_oauth_callback",
                &slot,
            );
            let mut answered = vec![
                next_control_response(&lines).await,
                next_control_response(&lines).await,
            ];
            answered.sort_by_key(|response| response["request_id"].to_string());
            for (response, request_id) in answered.iter().zip(["callback", "wait"]) {
                assert_eq!(
                    response,
                    &serde_json::json!({
                        "subtype": "success",
                        "request_id": request_id,
                        "response": {"account": {
                            "email": "fake@example.com",
                            "organization": "Fake Org",
                            "subscriptionType": "Claude Max",
                            "apiProvider": "firstParty",
                        }},
                    })
                );
            }
            assert!(lock_claude_oauth(&slot).is_none());
        });
        let exchange = server
            .requests()
            .into_iter()
            .find(|request| request.path == "/v1/oauth/token")
            .expect("the code's exchange");
        let body: serde_json::Value = serde_json::from_str(&exchange.body).unwrap();
        assert_eq!(body["grant_type"], "authorization_code");
        assert_eq!(body["code"], "pasted-code");
        assert_eq!(
            body["redirect_uri"],
            crate::constants::oauth::get_oauth_config()
                .unwrap()
                .manual_redirect_url
        );
    }

    /// CC `print.ts:3522-3527`, `:3567-3575`: a second request cleans up the
    /// first flow — its listener closed — and takes the slot, which the
    /// first flow, left pending, never empties.
    #[test]
    fn a_second_claude_authenticate_replaces_the_first() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        for _ in 0..2 {
            crate::services::oauth::queue_listener_socket_for_test(
                std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            );
        }
        let lines = capture_stdout_lines_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let slot = ClaudeOAuthSlot::default();
        let authenticate = serde_json::json!({"subtype": "claude_authenticate"});
        runtime.block_on(async {
            claude_authenticate(&oauth_control("first", authenticate.clone()), &slot).await;
            assert_eq!(next_control_response(&lines).await["subtype"], "success");
            let first = std::sync::Arc::clone(&lock_claude_oauth(&slot).as_ref().unwrap().service);
            let first_listener = first.listener_for_test().unwrap();
            assert!(!first_listener.is_closed_for_test());

            claude_authenticate(&oauth_control("second", authenticate), &slot).await;
            assert_eq!(next_control_response(&lines).await["subtype"], "success");
            assert!(first_listener.is_closed_for_test());
            let slot = lock_claude_oauth(&slot);
            let second = &slot.as_ref().unwrap().service;
            assert!(!std::sync::Arc::ptr_eq(&first, second));
            assert!(!second.listener_for_test().unwrap().is_closed_for_test());
        });
    }

    /// CC `print.ts:3568-3573`: a flow that settles after a later request
    /// replaced it leaves the slot to its successor (`claudeOAuth?.service
    /// === service`). On print's own topology — the session's current_thread
    /// runtime published as the process runtime — the pasted code only wakes
    /// the first flow, and the second request takes the slot before that flow
    /// runs its exchange (which the closed gate refuses) and its `.finally`.
    #[test]
    fn a_replaced_flow_that_settles_leaves_the_slot_to_its_successor() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        crate::utils::process_runtime::set_process_runtime_handle(runtime.handle().clone());
        assert_eq!(
            crate::utils::process_runtime::process_runtime_handle()
                .unwrap()
                .runtime_flavor(),
            tokio::runtime::RuntimeFlavor::CurrentThread
        );
        for _ in 0..2 {
            crate::services::oauth::queue_listener_socket_for_test(
                std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            );
        }
        let lines = capture_stdout_lines_for_test();
        let slot = ClaudeOAuthSlot::default();
        let authenticate = serde_json::json!({"subtype": "claude_authenticate"});
        runtime.block_on(async {
            claude_authenticate(&oauth_control("first", authenticate.clone()), &slot).await;
            assert_eq!(next_control_response(&lines).await["subtype"], "success");
            let first = std::sync::Arc::clone(&lock_claude_oauth(&slot).as_ref().unwrap().service);
            claude_oauth_callback_or_wait(
                &oauth_control(
                    "callback",
                    serde_json::json!({
                        "subtype": "claude_oauth_callback",
                        "authorizationCode": "first-code",
                        "state": "first-state",
                    }),
                ),
                "claude_oauth_callback",
                &slot,
            );
            claude_authenticate(&oauth_control("second", authenticate), &slot).await;
            let mut answered = vec![
                next_control_response(&lines).await,
                next_control_response(&lines).await,
            ];
            answered.sort_by_key(|response| response["request_id"].to_string());
            assert_eq!(
                answered[0],
                serde_json::json!({
                    "subtype": "error",
                    "request_id": "callback",
                    "error": crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE,
                })
            );
            assert_eq!(answered[1]["request_id"], "second");
            assert_eq!(answered[1]["subtype"], "success");
            let slot = lock_claude_oauth(&slot);
            let active = slot.as_ref().expect("the second flow keeps the slot");
            assert!(!std::sync::Arc::ptr_eq(&first, &active.service));
        });
        let body = crate::services::oauth::client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["code"], "first-code");
    }

    /// CC `print.ts:4470-4479`, `:3637-3644`: the fields
    /// `getAccountInformation()` set, in CC's order, and `apiProvider`; under
    /// a third-party provider (no account information) only `apiProvider`.
    #[test]
    fn sdk_account_leaves_out_what_cc_leaves_undefined() {
        assert_eq!(
            sdk_account(None, "bedrock").to_string(),
            r#"{"apiProvider":"bedrock"}"#
        );
        let account = crate::utils::auth::UserAccountInfo {
            subscription: Some("Claude Max".to_string()),
            token_source: None,
            api_key_source: Some(crate::utils::auth::ApiKeySource::LoginManagedKey),
            organization: Some("Org".to_string()),
            email: Some("user@example.com".to_string()),
        };
        assert_eq!(
            sdk_account(Some(account), "firstParty").to_string(),
            r#"{"email":"user@example.com","organization":"Org","subscriptionType":"Claude Max","apiKeySource":"/login managed key","apiProvider":"firstParty"}"#
        );
    }

    /// [`handle_control_request`] for tests that do not look at the
    /// elicitation registration or the prompt-suggestion option: a set and
    /// an option of its own, and no registration.
    async fn handle_control_request_for_test(
        control: ControlInput,
        initialized: &mut bool,
        engine: &mut QueryEngine,
        sdk_control: &SdkControlBridge,
    ) -> bool {
        handle_control_request(
            control,
            initialized,
            &mut false,
            engine,
            sdk_control,
            &ElicitationRegistered::default(),
            &|_| {},
            &ClaudeOAuthSlot::default(),
        )
        .await
    }

    /// A `handleElicitation` that records what reaches it and answers with
    /// `answer`.
    fn recording_handle_elicitation(
        calls: &std::sync::Arc<
            std::sync::Mutex<
                Vec<(
                    String,
                    crate::services::mcp::elicitation_handler::ElicitationRequestParams,
                )>,
            >,
        >,
        answer: crate::services::mcp::elicitation_handler::ElicitationAction,
    ) -> crate::tool::HandleElicitationCallback {
        let calls = std::sync::Arc::clone(calls);
        crate::tool::HandleElicitationCallback::new(move |server_name, params, _signal| {
            calls.lock().unwrap().push((server_name, params));
            Box::pin(async move {
                crate::services::mcp::elicitation_handler::ElicitationResult::new(answer)
            })
        })
    }

    fn form_elicit_request(message: &str) -> rmcp::model::ElicitRequestParams {
        serde_json::from_value(serde_json::json!({
            "mode": "form",
            "message": message,
            "requestedSchema": {"type": "object", "properties": {}},
        }))
        .expect("form params")
    }

    /// CC `print.ts:1262-1385`: only a connected, non-SDK client gets the
    /// handlers, once (`elicitationRegistered`); the request handler hands an
    /// unanswered request to `handleElicitation` with the server's name and
    /// its params.
    #[test]
    fn print_registers_elicitation_handlers_once_per_connected_non_sdk_server() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationAction, ElicitationRequestParams,
        };
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig, Transport};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let docs = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        let mut sdk_config = ScopedMcpServerConfig::stdio_for_test("sdk");
        sdk_config.transport = Transport::Sdk;
        let sdk = McpServerConnection::connected_for_test("sdk", sdk_config);
        let later =
            McpServerConnection::pending("later", ScopedMcpServerConfig::stdio_for_test("later"));
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let later_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let registered = ElicitationRegistered::default();
        let output: SharedHeadlessOutput =
            std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("text", false)));

        register_elicitation_handlers(
            &[docs.clone(), sdk.clone(), later],
            &registered,
            &recording_handle_elicitation(&calls, ElicitationAction::Accept),
            &output,
        );
        assert_eq!(
            registered.lock().unwrap().iter().collect::<Vec<_>>(),
            ["docs"]
        );
        assert!(
            sdk.as_connected()
                .unwrap()
                .client
                .elicitation_handler_for_test()
                .is_none(),
            "an SDK server's elicitation is not print's"
        );
        // A registered server keeps its first handler.
        register_elicitation_handlers(
            &[docs.clone()],
            &registered,
            &recording_handle_elicitation(&later_calls, ElicitationAction::Decline),
            &output,
        );

        let handler = docs
            .as_connected()
            .unwrap()
            .client
            .elicitation_handler_for_test()
            .expect("docs has the print handler");
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handler(
                form_elicit_request("Pick one"),
                "1".to_string(),
                crate::tool::AbortController::default(),
            ));
        assert_eq!(result.action, ElicitationAction::Accept);
        let calls = calls.lock().unwrap();
        let [(server_name, ElicitationRequestParams::Form { message, .. })] = calls.as_slice()
        else {
            panic!("one form request reached handleElicitation: {calls:?}");
        };
        assert_eq!(server_name, "docs");
        assert_eq!(message, "Pick one");
        assert!(later_calls.lock().unwrap().is_empty());
    }

    /// CC `print.ts:1330-1338` passes `extra.signal`: the request's
    /// cancellation aborts what `handleElicitation` is waiting on.
    #[test]
    fn a_cancelled_print_elicitation_aborts_the_sdk_request() {
        use crate::services::mcp::elicitation_handler::{ElicitationAction, ElicitationResult};
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let docs = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        // Answers only once its signal aborts, with a marker action.
        let waits_for_abort = crate::tool::HandleElicitationCallback::new(
            |_, _, signal: crate::tool::AbortController| {
                Box::pin(async move {
                    let (aborted, on_abort) = tokio::sync::oneshot::channel::<()>();
                    let aborted = std::sync::Mutex::new(Some(aborted));
                    let _listener = signal.add_abort_listener(move |_| {
                        if let Some(aborted) = aborted.lock().unwrap().take() {
                            let _ = aborted.send(());
                        }
                    });
                    if !signal.is_aborted() {
                        let _ = on_abort.await;
                    }
                    ElicitationResult::new(ElicitationAction::Decline)
                })
            },
        );
        register_elicitation_handlers(
            std::slice::from_ref(&docs),
            &ElicitationRegistered::default(),
            &waits_for_abort,
            &std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("text", false))),
        );
        let handler = docs
            .as_connected()
            .unwrap()
            .client
            .elicitation_handler_for_test()
            .expect("docs has the print handler");
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handler(
                form_elicit_request("Pick one"),
                "1".to_string(),
                aborted_signal(),
            ));
        assert_eq!(
            result.action,
            ElicitationAction::Decline,
            "the abort reached it"
        );
    }

    /// A request cancelled before it reaches the SDK leg (during the hooks)
    /// is handed on with its signal already aborted, so `sendRequest` sends
    /// nothing (`structuredIO.ts:483-485`; the bridge side is
    /// `sdk_elicitation_sends_the_schema_and_cancels_on_abort`).
    #[test]
    fn an_already_cancelled_print_elicitation_reaches_the_sdk_leg_aborted() {
        use crate::services::mcp::elicitation_handler::{ElicitationAction, ElicitationResult};
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let docs = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        let aborted_on_arrival = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let records = crate::tool::HandleElicitationCallback::new({
            let aborted_on_arrival = std::sync::Arc::clone(&aborted_on_arrival);
            move |_, _, signal: crate::tool::AbortController| {
                aborted_on_arrival.lock().unwrap().push(signal.is_aborted());
                Box::pin(async { ElicitationResult::new(ElicitationAction::Cancel) })
            }
        });
        register_elicitation_handlers(
            std::slice::from_ref(&docs),
            &ElicitationRegistered::default(),
            &records,
            &std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("text", false))),
        );
        let handler = docs
            .as_connected()
            .unwrap()
            .client
            .elicitation_handler_for_test()
            .expect("docs has the print handler");
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(handler(
                form_elicit_request("Pick one"),
                "1".to_string(),
                aborted_signal(),
            ));
        assert_eq!(result.action, ElicitationAction::Cancel);
        assert_eq!(aborted_on_arrival.lock().unwrap().as_slice(), [true]);
    }

    /// CC `print.ts:1295-1299`, `:1340-1346`: print's elicitation hooks run
    /// under the request's `extra.signal`. With it live both the Elicitation
    /// and the ElicitationResult hook run; with it aborted neither does.
    #[cfg(unix)]
    #[test]
    fn print_elicitation_hooks_run_under_the_requests_signal() {
        use crate::services::mcp::elicitation_handler::ElicitationAction;
        use crate::services::mcp::elicitation_handler::test_support::{
            marker_hooks, with_elicitation_hooks,
        };
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        let _guard = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!(
            "cometix-print-elicitation-hooks-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (elicitation, result) = marker_hooks(&dir);
        let ran = |dir: &std::path::Path| {
            (
                dir.join("elicitation-ran").exists(),
                dir.join("result-ran").exists(),
            )
        };
        with_elicitation_hooks(&elicitation, &result, || {
            let docs = McpServerConnection::connected_for_test(
                "docs",
                ScopedMcpServerConfig::stdio_for_test("docs"),
            );
            let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            register_elicitation_handlers(
                std::slice::from_ref(&docs),
                &ElicitationRegistered::default(),
                &recording_handle_elicitation(&calls, ElicitationAction::Accept),
                &std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("text", false))),
            );
            let handler = docs
                .as_connected()
                .unwrap()
                .client
                .elicitation_handler_for_test()
                .expect("docs has the print handler");
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();

            runtime.block_on(handler(
                form_elicit_request("Pick one"),
                "1".to_string(),
                crate::tool::AbortController::default(),
            ));
            assert_eq!(ran(&dir), (true, true), "the hooks run under a live signal");
            std::fs::remove_file(dir.join("elicitation-ran")).unwrap();
            std::fs::remove_file(dir.join("result-ran")).unwrap();

            runtime.block_on(handler(
                form_elicit_request("Pick one"),
                "2".to_string(),
                aborted_signal(),
            ));
            assert_eq!(ran(&dir), (false, false), "an aborted signal runs no hook");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `extra.signal` of a request the server has cancelled.
    fn aborted_signal() -> crate::tool::AbortController {
        let signal = crate::tool::AbortController::default();
        signal.abort();
        signal
    }

    /// CC `print.ts:3209`: `mcp_toggle` forgets the server's registration
    /// too.
    #[tokio::test]
    async fn mcp_toggle_forgets_the_servers_elicitation_registration() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let registered = ElicitationRegistered::default();
        registered.lock().unwrap().insert("ghost".to_string());
        let mut initialized = false;
        handle_control_request(
            ControlInput {
                request_id: "r".to_string(),
                request: serde_json::json!({
                    "subtype": "mcp_toggle",
                    "serverName": "ghost",
                    "enabled": true,
                }),
            },
            &mut initialized,
            &mut false,
            &mut engine,
            &SdkControlBridge::default(),
            &registered,
            &|_| panic!("nothing connected"),
            &ClaudeOAuthSlot::default(),
        )
        .await;
        assert!(registered.lock().unwrap().is_empty());
    }

    /// CC `print.ts:1355-1380`: a completion notification becomes a
    /// `system/elicitation_complete` event on the output queue.
    #[test]
    fn a_print_elicitation_completion_is_written_as_a_system_event() {
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let docs = McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig::stdio_for_test("docs"),
        );
        let output: SharedHeadlessOutput =
            std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("text", false)));
        register_elicitation_handlers(
            std::slice::from_ref(&docs),
            &ElicitationRegistered::default(),
            &crate::tool::HandleElicitationCallback::default(),
            &output,
        );
        let complete = docs
            .as_connected()
            .unwrap()
            .client
            .notification_handler_for_test(
                crate::services::mcp::elicitation_handler::ELICITATION_COMPLETE_NOTIFICATION_METHOD,
            )
            .expect("docs has the completion handler");
        futures::executor::block_on(complete(Some(serde_json::json!({"elicitationId": "e-1"}))));
        let event = output
            .lock()
            .unwrap()
            .last_message
            .clone()
            .expect("the event was written");
        assert_eq!(event["type"], "system");
        assert_eq!(event["subtype"], "elicitation_complete");
        assert_eq!(event["mcp_server_name"], "docs");
        assert_eq!(event["elicitation_id"], "e-1");
        assert_eq!(
            event["session_id"],
            crate::bootstrap::state::get_session_id()
        );
    }

    /// CC `print.ts:2189-2198` over text input: the input has closed, so
    /// the SDK request cancels at once (`structuredIO.ts:480-482`).
    #[test]
    fn text_mode_sdk_elicitation_cancels_on_the_closed_input() {
        use crate::services::mcp::elicitation_handler::{
            ElicitationAction, ElicitationRequestParams,
        };
        let structured_io = SdkControlBridge::default();
        structured_io.close_input();
        let handle_elicitation = sdk_handle_elicitation(&structured_io);
        let handler = handle_elicitation.get().expect("print always passes one");
        let result = futures::executor::block_on(handler(
            "docs".to_string(),
            ElicitationRequestParams::Form {
                message: "Pick one".to_string(),
                requested_schema: serde_json::json!({}),
            },
            crate::tool::AbortController::default(),
        ));
        assert_eq!(result.action, ElicitationAction::Cancel);
    }

    /// CC `print.ts:3136`: `mcp_reconnect` forgets the server's
    /// registration before it looks the server up.
    #[tokio::test]
    async fn mcp_reconnect_forgets_the_servers_elicitation_registration() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let registered = ElicitationRegistered::default();
        registered.lock().unwrap().insert("ghost".to_string());
        let mut initialized = false;
        handle_control_request(
            ControlInput {
                request_id: "r".to_string(),
                request: serde_json::json!({"subtype": "mcp_reconnect", "serverName": "ghost"}),
            },
            &mut initialized,
            &mut false,
            &mut engine,
            &SdkControlBridge::default(),
            &registered,
            &|_| panic!("nothing connected"),
            &ClaudeOAuthSlot::default(),
        )
        .await;
        assert!(registered.lock().unwrap().is_empty());
    }

    /// A connected record with no connection behind it, from `plugin_source`,
    /// declaring `claude/channel` when `channel` is set. A plugin's server is
    /// named `plugin:<plugin>:<server>`, the name a plugin `--channels` entry
    /// matches (`findChannelEntry`, `channelNotification.ts:161-173`).
    fn channel_connection(
        name: &str,
        plugin_source: Option<&str>,
        channel: bool,
    ) -> crate::services::mcp::types::McpServerConnection {
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        let mut config = ScopedMcpServerConfig::stdio_for_test(name);
        config.plugin_source = plugin_source.map(str::to_owned);
        let mut server = McpServerConnection::connected_for_test(name, config);
        if let McpServerConnection::Connected(connected) = &mut server {
            connected.capabilities.experimental = Some(
                channel
                    .then(|| {
                        (
                            crate::services::mcp::channel_notification::CHANNEL_EXPERIMENTAL_CAPABILITY
                                .to_string(),
                            serde_json::Map::new(),
                        )
                    })
                    .into_iter()
                    .collect(),
            );
        }
        server
    }

    /// The gate's inputs, everything open, the session's `--channels` list as
    /// it is when the gate reads it, and `allowlist` the approved plugins.
    fn channel_gate_now(
        allowlist: &[(&str, &str)],
    ) -> crate::services::mcp::channel_notification::ChannelRuntimeGateContext {
        use crate::services::mcp::channel_allowlist::ChannelAllowlistEntry;
        use crate::services::mcp::channel_notification::{
            ChannelAllowlistSource, ChannelRuntimeGateContext, EffectiveChannelAllowlist,
        };
        ChannelRuntimeGateContext {
            channels_enabled: true,
            has_claude_ai_oauth: true,
            subscription: Some("max".to_string()),
            policy_channels_enabled: None,
            session_channels: crate::bootstrap::state::get_allowed_channels(),
            allowlist: EffectiveChannelAllowlist {
                entries: allowlist
                    .iter()
                    .map(|(plugin, marketplace)| ChannelAllowlistEntry {
                        plugin: plugin.to_string(),
                        marketplace: marketplace.to_string(),
                    })
                    .collect(),
                source: ChannelAllowlistSource::Ledger,
            },
        }
    }

    /// A message the server's channel handler gets queues as CC's enqueue
    /// does (`print.ts:4734-4757`); `false` when the server has no handler.
    fn channel_handler_queues_a_message(
        connection: &crate::services::mcp::types::McpServerConnection,
    ) -> bool {
        use crate::services::mcp::channel_notification::CHANNEL_MESSAGE_NOTIFICATION_METHOD;
        use crate::utils::message_queue_manager::{clear_command_queue, get_command_queue};
        let connected = connection.as_connected().expect("connected");
        let Some(handler) = connected
            .client
            .notification_handler_for_test(CHANNEL_MESSAGE_NOTIFICATION_METHOD)
        else {
            return false;
        };
        clear_command_queue();
        futures::executor::block_on(handler(Some(serde_json::json!({
            "content": "hello",
            "meta": { "thread_ts": "1" }
        }))));
        let queue = get_command_queue();
        clear_command_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].mode, "prompt");
        assert!(queue[0].is_meta);
        assert!(queue[0].skip_slash_commands);
        assert_eq!(
            queue[0].value,
            format!(
                "<channel source=\"{}\" thread_ts=\"1\">\nhello\n</channel>",
                connected.name
            )
        );
        true
    }

    /// CC `handleChannelEnable` (`print.ts:4680-4697`): a server that is not
    /// connected — a `serverName` that is absent or not a string names none,
    /// and prints as JS prints it — or whose plugin source names no
    /// marketplace, is refused before the `--channels` list is touched.
    #[test]
    fn channel_enable_refuses_a_server_it_cannot_enable() {
        use crate::bootstrap::state::{get_allowed_channels, set_allowed_channels};
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        set_allowed_channels(Vec::new());
        let telegram = serde_json::json!("telegram");
        let pending = McpServerConnection::pending(
            "telegram",
            ScopedMcpServerConfig::stdio_for_test("telegram"),
        );
        let open = || channel_gate_now(&[("telegram", "claude-plugins")]);
        for pool in [Vec::new(), vec![pending]] {
            assert_eq!(
                enable_channel(Some(&telegram), &pool, open),
                Err("server telegram is not connected".to_string())
            );
        }
        let pool = [
            channel_connection("undefined", Some("undefined@claude-plugins"), true),
            channel_connection("5", Some("5@claude-plugins"), true),
        ];
        assert_eq!(
            enable_channel(None, &pool, open),
            Err("server undefined is not connected".to_string())
        );
        assert_eq!(
            enable_channel(Some(&serde_json::json!(5)), &pool, open),
            Err("server 5 is not connected".to_string())
        );
        for source in [None, Some(""), Some("telegram"), Some("telegram@")] {
            assert_eq!(
                enable_channel(
                    Some(&telegram),
                    &[channel_connection("telegram", source, true)],
                    open
                ),
                Err(
                    "server telegram is not plugin-sourced; channel_enable requires a marketplace plugin"
                        .to_string()
                ),
                "{source:?}"
            );
        }
        assert!(get_allowed_channels().is_empty());
    }

    /// CC `print.ts:4699-4722`: the entry goes in before the gate reads the
    /// list, and a skip takes out only the entry it put in.
    #[test]
    fn channel_enable_rolls_back_only_the_entry_a_skipped_gate_appended() {
        use crate::bootstrap::state::{ChannelEntry, get_allowed_channels, set_allowed_channels};
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        let other = ChannelEntry::server("planner", true);
        set_allowed_channels(vec![other.clone()]);
        let telegram = serde_json::json!("plugin:telegram:telegram");
        let server = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            true,
        );
        let mut gate_saw = Vec::new();
        assert_eq!(
            enable_channel(Some(&telegram), std::slice::from_ref(&server), || {
                let context = channel_gate_now(&[]);
                gate_saw = context.session_channels.clone();
                context
            }),
            Err("plugin telegram@claude-plugins is not on the approved channels allowlist (use --dangerously-load-development-channels for local dev)".to_string())
        );
        assert_eq!(
            gate_saw,
            [
                other.clone(),
                ChannelEntry::plugin("telegram", "claude-plugins", false)
            ]
        );
        assert_eq!(get_allowed_channels(), [other.clone()]);
        assert!(!channel_handler_queues_a_message(&server));

        // Listed already, here as a dev entry: nothing is appended and the
        // skip keeps it.
        let listed = ChannelEntry::plugin("telegram", "claude-plugins", true);
        set_allowed_channels(vec![other.clone(), listed.clone()]);
        let undeclared = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            false,
        );
        let mut gate_saw = Vec::new();
        assert_eq!(
            enable_channel(Some(&telegram), std::slice::from_ref(&undeclared), || {
                let context = channel_gate_now(&[]);
                gate_saw = context.session_channels.clone();
                context
            }),
            Err("server did not declare claude/channel capability".to_string())
        );
        assert_eq!(gate_saw, [other.clone(), listed.clone()]);
        assert_eq!(get_allowed_channels(), [other, listed]);
    }

    /// CC `print.ts:4724-4758`: a register binds the handler that queues each
    /// channel message for the drain; enabling again appends no second entry.
    /// The lookup takes the connected client of that name, past a pending one
    /// (`:4680-4682`).
    #[test]
    fn channel_enable_binds_the_channel_handler_once_the_gate_registers() {
        use crate::bootstrap::state::{ChannelEntry, get_allowed_channels, set_allowed_channels};
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        set_allowed_channels(Vec::new());
        let server = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            true,
        );
        let pool = [
            channel_connection(
                "plugin:planner:planner",
                Some("planner@claude-plugins"),
                true,
            ),
            McpServerConnection::pending(
                "plugin:telegram:telegram",
                ScopedMcpServerConfig::stdio_for_test("plugin:telegram:telegram"),
            ),
            server.clone(),
        ];
        let telegram = serde_json::json!("plugin:telegram:telegram");
        let approved = || channel_gate_now(&[("telegram", "claude-plugins")]);
        assert_eq!(enable_channel(Some(&telegram), &pool, approved), Ok(()));
        assert!(channel_handler_queues_a_message(&server));
        assert!(!channel_handler_queues_a_message(&pool[0]));
        assert_eq!(enable_channel(Some(&telegram), &pool, approved), Ok(()));
        assert_eq!(
            get_allowed_channels(),
            [ChannelEntry::plugin("telegram", "claude-plugins", false)]
        );
    }

    /// CC `reregisterChannelHandlerAfterReconnect` (`print.ts:4790-4834`): a
    /// connected server the gate registers gets the handler again; one the
    /// gate skips gets nothing. The gate's inputs are not read for a
    /// connection that is not connected or a server without the capability
    /// (`:4790`, `channelNotification.ts:200`).
    #[test]
    fn a_reconnected_channel_server_is_bound_again_only_when_the_gate_registers() {
        use crate::bootstrap::state::{ChannelEntry, set_allowed_channels};
        use crate::services::mcp::types::{McpServerConnection, ScopedMcpServerConfig};
        let _queue_lock = crate::utils::message_queue_manager::TEST_QUEUE_LOCK
            .lock()
            .unwrap();
        set_allowed_channels(vec![ChannelEntry::plugin(
            "telegram",
            "claude-plugins",
            false,
        )]);
        let approved = || channel_gate_now(&[("telegram", "claude-plugins")]);
        let server = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            true,
        );
        reregister_channel_handler(&server, approved);
        assert!(channel_handler_queues_a_message(&server));

        let unapproved = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            true,
        );
        reregister_channel_handler(&unapproved, || channel_gate_now(&[]));
        assert!(!channel_handler_queues_a_message(&unapproved));
        let unlisted = channel_connection(
            "plugin:planner:planner",
            Some("planner@claude-plugins"),
            true,
        );
        reregister_channel_handler(&unlisted, approved);
        assert!(!channel_handler_queues_a_message(&unlisted));

        let not_read =
            || -> crate::services::mcp::channel_notification::ChannelRuntimeGateContext {
                panic!("the gate's inputs were read")
            };
        reregister_channel_handler(
            &McpServerConnection::pending(
                "plugin:telegram:telegram",
                ScopedMcpServerConfig::stdio_for_test("plugin:telegram:telegram"),
            ),
            not_read,
        );
        let undeclared = channel_connection(
            "plugin:telegram:telegram",
            Some("telegram@claude-plugins"),
            false,
        );
        reregister_channel_handler(&undeclared, not_read);
        assert!(!channel_handler_queues_a_message(&undeclared));
    }

    fn sdk_stream() -> Vec<serde_json::Value> {
        vec![
            serde_json::json!({"type": "system", "subtype": "init"}),
            serde_json::json!({"type": "stream_event", "event": {}}),
            serde_json::json!({"type": "assistant", "message": {}}),
            serde_json::json!({"type": "system", "subtype": "task_started"}),
            serde_json::json!({"type": "control_request", "request_id": "r"}),
            serde_json::json!({"type": "result", "subtype": "success"}),
            serde_json::json!({"type": "keep_alive"}),
        ]
    }

    /// CC `print.ts:847-928`: json prints the last message that is not
    /// control traffic, a stream event or an SDK-only system event — the
    /// result — or with `--verbose` all such messages as one array.
    #[test]
    fn json_output_keeps_what_the_official_loop_keeps() {
        let mut plain = HeadlessOutput::new("json", false);
        let mut verbose = HeadlessOutput::new("json", true);
        for message in sdk_stream() {
            plain.write(message.clone());
            verbose.write(message);
        }
        assert_eq!(
            plain.final_json().unwrap(),
            Some(serde_json::json!({"type": "result", "subtype": "success"}))
        );
        let Some(serde_json::Value::Array(all)) = verbose.final_json().unwrap() else {
            panic!("verbose json prints one array");
        };
        assert_eq!(
            all.iter()
                .map(|message| message["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["system", "assistant", "result"]
        );
        assert_eq!(all[0]["subtype"], "init");
    }

    /// CC `print.ts:892-914`: the full exclusion list, and nothing else —
    /// a message after the result (a rate-limit event, say) becomes the last
    /// message, so json has no result to print.
    #[test]
    fn the_last_message_skips_exactly_the_official_exclusions() {
        let excluded = [
            serde_json::json!({"type": "control_response"}),
            serde_json::json!({"type": "control_request"}),
            serde_json::json!({"type": "control_cancel_request"}),
            serde_json::json!({"type": "system", "subtype": "session_state_changed"}),
            serde_json::json!({"type": "system", "subtype": "task_notification"}),
            serde_json::json!({"type": "system", "subtype": "task_started"}),
            serde_json::json!({"type": "system", "subtype": "task_progress"}),
            serde_json::json!({"type": "system", "subtype": "post_turn_summary"}),
            serde_json::json!({"type": "stream_event"}),
            serde_json::json!({"type": "keep_alive"}),
            serde_json::json!({"type": "streamlined_text"}),
            serde_json::json!({"type": "streamlined_tool_use_summary"}),
            serde_json::json!({"type": "prompt_suggestion"}),
        ];
        let result = serde_json::json!({"type": "result", "subtype": "success"});
        let mut output = HeadlessOutput::new("json", true);
        output.write(result.clone());
        for message in excluded {
            output.write(message);
        }
        // Other system subtypes are kept.
        output.write(serde_json::json!({"type": "system", "subtype": "compact_boundary"}));
        assert_eq!(output.messages.len(), 2);
        assert_eq!(output.final_json(), Err("No messages returned".to_string()));

        let mut late_event = HeadlessOutput::new("json", false);
        late_event.write(result);
        late_event.write(serde_json::json!({"type": "rate_limit_event"}));
        assert_eq!(
            late_event.final_json(),
            Err("No messages returned".to_string())
        );
    }

    /// CC `main.tsx:1848` (`--verbose ?? globalConfig.verbose`) and
    /// `print.ts:787-793` (stream-json output requires it).
    #[test]
    fn headless_verbose_falls_back_to_the_global_config_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let flag = CliConfig {
            verbose: true,
            ..CliConfig::default()
        };
        let mut config = crate::utils::config::GlobalConfig::default();
        crate::utils::config::set_test_global_config(Some(config.clone()));
        assert_eq!(headless_verbose(&CliConfig::default(), "text"), Some(false));
        assert_eq!(headless_verbose(&CliConfig::default(), "stream-json"), None);
        assert_eq!(headless_verbose(&flag, "stream-json"), Some(true));
        config.verbose = Some(true);
        crate::utils::config::set_test_global_config(Some(config));
        assert_eq!(
            headless_verbose(&CliConfig::default(), "stream-json"),
            Some(true)
        );
        crate::utils::config::set_test_global_config(None);
    }

    /// CC `cli/ndjsonSafeStringify.ts`: stream-json lines escape U+2028 and
    /// U+2029; the value parses back unchanged.
    #[test]
    fn stream_json_lines_escape_javascript_line_terminators_like_official() {
        let value = serde_json::json!({"text": "a\u{2028}b\u{2029}c"});
        let line = ndjson_safe_stringify(&value);
        assert_eq!(line, "{\"text\":\"a\\u2028b\\u2029c\"}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            value
        );
    }

    /// CC `print.ts:919-921`: json without a final result throws `No messages
    /// returned`; text and stream-json print nothing more at the end.
    #[test]
    fn only_json_has_a_final_print_like_official() {
        let mut no_result = HeadlessOutput::new("json", false);
        no_result.write(serde_json::json!({"type": "assistant", "message": {}}));
        assert_eq!(
            no_result.final_json(),
            Err("No messages returned".to_string())
        );
        for format in ["text", "stream-json"] {
            let mut output = HeadlessOutput::new(format, true);
            for message in sdk_stream() {
                output.write(message);
            }
            assert_eq!(output.final_json(), Ok(None), "{format}");
        }
    }

    /// CC `print.ts:931-956`: text prints the success result with a newline
    /// added when it has none, and one short line per error subtype, written
    /// as is; `${options.maxTurns}` is the Number or `undefined`. The exit
    /// code is the last result's `is_error` (`:972-974`).
    #[test]
    fn text_prints_the_last_result_like_official() {
        let result = |subtype: &str, is_error: bool, text: &str| serde_json::json!({"type": "result", "subtype": subtype, "is_error": is_error, "result": text});
        let with_max_turns = CliConfig {
            max_turns: Some("0x3".to_string()),
            ..CliConfig::default()
        };
        for (config, last, printed, exit_code) in [
            (
                CliConfig::default(),
                result("success", false, "done"),
                "done\n",
                0,
            ),
            (
                CliConfig::default(),
                result("success", false, "done\n"),
                "done\n",
                0,
            ),
            (
                CliConfig::default(),
                result("success", true, "API Error: 500"),
                "API Error: 500\n",
                1,
            ),
            (
                CliConfig::default(),
                result("error_during_execution", true, ""),
                "Execution error",
                1,
            ),
            (
                with_max_turns,
                result("error_max_turns", true, ""),
                "Error: Reached max turns (3)",
                1,
            ),
            (
                CliConfig::default(),
                result("error_max_budget_usd", true, ""),
                "Error: Exceeded USD budget (undefined)",
                1,
            ),
            (
                CliConfig::default(),
                result("error_max_structured_output_retries", true, ""),
                "Error: Failed to provide valid structured output after maximum retries",
                1,
            ),
        ] {
            let mut output = HeadlessOutput::new("text", false);
            output.write(last.clone());
            assert_eq!(
                output.final_text(&config),
                Ok(printed.to_string()),
                "{last}"
            );
            assert_eq!(output.finish(&config), exit_code, "{last}");
        }
        // No result to print: CC's `No messages returned` rejection is only
        // logged, and nothing sets the exit code.
        let mut no_result = HeadlessOutput::new("text", false);
        no_result.write(serde_json::json!({"type": "assistant", "message": {}}));
        assert_eq!(
            no_result.final_text(&CliConfig::default()),
            Err("No messages returned".to_string())
        );
        assert_eq!(no_result.finish(&CliConfig::default()), 0);
    }

    /// CC `print.ts:2424-2452`: the error result `run()`'s catch writes when
    /// the ask throws — zero durations and turns, empty accounting, and the
    /// error followed by every in-memory error.
    #[test]
    fn a_throwing_ask_ends_in_the_catch_result_like_official() {
        let result = ask_error_result("boom");
        assert_eq!(
            result
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "type",
                "subtype",
                "duration_ms",
                "duration_api_ms",
                "is_error",
                "num_turns",
                "stop_reason",
                "session_id",
                "total_cost_usd",
                "usage",
                "modelUsage",
                "permission_denials",
                "uuid",
                "errors"
            ]
        );
        assert_eq!(
            (
                &result["subtype"],
                &result["is_error"],
                &result["num_turns"],
                &result["errors"][0],
                &result["usage"]["service_tier"]
            ),
            (
                &serde_json::json!("error_during_execution"),
                &serde_json::json!(true),
                &serde_json::json!(0),
                &serde_json::json!("boom"),
                &serde_json::json!("standard")
            )
        );
    }

    /// CC print `--continue` (`print.ts:4908-4915` →
    /// `loadConversationForResume`) reads the original cwd's project
    /// directory, as the interactive launch does; the process cwd (here the
    /// repository the tests run in) plays no part.
    #[test]
    fn headless_continue_reads_the_original_cwd_project_dir() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let root =
            std::env::temp_dir().join(format!("cometix-print-continue-{}", uuid::Uuid::new_v4()));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let original = root.join("project");
        std::fs::create_dir_all(&original).unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at(&original);
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();
        let id = uuid::Uuid::new_v4().to_string();
        let path = crate::utils::session_storage::get_session_file_path(
            &original.display().to_string(),
            &id,
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = serde_json::json!({"type":"user","uuid":"print-continue-user","parentUuid":null,
            "sessionId":id,"cwd":original,"timestamp":"2026-10-29T01:00:00Z",
            "message":{"role":"user","content":"continue in print"}});
        std::fs::write(&path, format!("{row}\n")).unwrap();

        let seed = load_headless_resume(
            &CliConfig {
                continue_session: true,
                ..CliConfig::default()
            },
            "text",
        );
        let resumed_session_id = crate::bootstrap::state::get_session_id();
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = std::fs::remove_dir_all(&root);

        assert!(matches!(seed, Ok(Some(_))), "{:?}", seed.err());
        assert_eq!(resumed_session_id, id);
    }

    /// A pinned temp project with one session file of `rows` under its project
    /// dir; restores the session identity, cwds and process cwd on drop.
    struct PrintResumeFixture {
        root: std::path::PathBuf,
        original: std::path::PathBuf,
        _project: crate::utils::test_env::PinnedProjectDir,
        _config: EnvVarGuard,
        _interactive: crate::bootstrap::state::IsInteractiveGuard,
        previous_session: (String, Option<std::path::PathBuf>),
        previous_process_cwd: std::path::PathBuf,
    }

    impl PrintResumeFixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("cometix-print-{name}-{}", uuid::Uuid::new_v4()));
            let original = root.join("project");
            std::fs::create_dir_all(&original).unwrap();
            // Resuming runs SessionStart('resume') in the loader; no settings
            // layer of the host may add one.
            crate::services::hooks::test_support::capture_no_settings_hooks();
            // `-p` marks the session non-interactive at entry
            // (`main::initialize_is_interactive`), so todo v2 is off.
            let interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
            crate::bootstrap::state::set_is_interactive(false);
            Self {
                _interactive: interactive,
                _config: EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
                _project: crate::utils::test_env::PinnedProjectDir::at(&original),
                previous_session: (
                    crate::bootstrap::state::get_session_id(),
                    crate::bootstrap::state::get_session_project_dir(),
                ),
                previous_process_cwd: std::env::current_dir().unwrap(),
                root,
                original,
            }
        }

        fn write_session(&self, id: &str, extra: &[serde_json::Value]) -> std::path::PathBuf {
            let path = crate::utils::session_storage::get_session_file_path(
                &self.original.display().to_string(),
                id,
            );
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut lines = vec![
                serde_json::json!({"type":"user","uuid":format!("{id}-user"),
                "parentUuid":null,"sessionId":id,"cwd":self.original,
                "timestamp":"2026-10-29T01:00:00Z","message":{"role":"user","content":"resume me"}}),
            ];
            lines.extend(extra.iter().cloned());
            let text = lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>();
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for PrintResumeFixture {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous_process_cwd);
            crate::bootstrap::state::switch_session(
                self.previous_session.0.clone(),
                self.previous_session.1.clone(),
            );
            crate::utils::worktree::restore_worktree_session(None);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A SessionStart hook that appends its input to `marker` and prints
    /// `output` as its JSON result.
    fn capture_session_start_hooks(marker: &std::path::Path, output: &str) {
        let path = marker.display().to_string().replace('\'', "'\\''");
        let output = output.replace('\'', "'\\''");
        let command = format!("cat >> '{path}'; printf '\\n' >> '{path}'; printf '%s' '{output}'");
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "SessionStart": [{"hooks": [{"type": "command", "command": command}]}]
                })),
                ..Default::default()
            },
            None,
            false,
        );
    }

    /// A local Messages API on `runtime` that answers every request with one
    /// text block (`Done.`), for headless turns that reach the model. The
    /// guards point the client at it.
    fn spawn_messages_api(
        runtime: &tokio::runtime::Runtime,
    ) -> (Vec<EnvVarGuard>, tokio::task::JoinHandle<()>) {
        spawn_scripted_messages_api(runtime, |_| ApiReply::Text("Done.".to_string()))
    }

    /// What [`spawn_scripted_messages_api`] answers one request with.
    enum ApiReply {
        /// A streamed reply of one text block.
        Text(String),
        /// A streamed reply of these content blocks, each a `text` block
        /// (`{"type":"text","text":…}`), a `tool_use` block (`{"type":
        /// "tool_use","id":…,"name":…,"input":…}`), a `thinking` block
        /// (`{"type":"thinking","thinking":…,"signature":…}`, streamed in
        /// deltas) or a block that comes whole at its `content_block_start`
        /// with no delta after (such as `compaction`). It stops with
        /// `tool_use` when it has one.
        Blocks(Vec<serde_json::Value>),
        /// [`Self::Blocks`] stopping with this `stop_reason`.
        Stopped(Vec<serde_json::Value>, &'static str),
        /// An API error with this status and `retry-after: 0`, so a
        /// retryable status is retried at once.
        Status(u16),
        /// A stream that stops inside a text block (`message_start`,
        /// `content_block_start`, one `text_delta`): once those are written
        /// the callback runs, and the connection stays open until the
        /// client drops it.
        StallInTextBlock(String, std::sync::Arc<dyn Fn() + Send + Sync>),
        /// A stream that completes one thinking block (`thinking_delta`,
        /// `signature_delta`, `content_block_stop`) and stops before any
        /// other: the same stall as [`Self::StallInTextBlock`] after it.
        StallAfterThinking(String, std::sync::Arc<dyn Fn() + Send + Sync>),
        /// The reply, written once the command queue holds a command with
        /// this value (waited for on the queue's change events).
        AfterQueued(String, Box<ApiReply>),
        /// The reply, written once print's loop has taken everything sent on
        /// this input. Taking it has no event, so this yields until the
        /// channel is empty.
        AfterInputTaken(
            async_channel::Sender<Result<StructuredInput, String>>,
            Box<ApiReply>,
        ),
        /// The reply, written once the test sends on this channel. No other
        /// request is accepted meanwhile.
        AfterSignal(async_channel::Receiver<()>, Box<ApiReply>),
    }

    /// A fresh `message.id` for each scripted response, as the API gives one:
    /// assistants sharing an id merge in the next request, even across a tool
    /// result (`messages.ts:2245-2263`).
    fn scripted_message_id(prefix: &str) -> String {
        static RESPONSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = RESPONSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{prefix}_{count}")
    }

    /// The SSE body of a streamed reply made of `blocks`: 10 input tokens at
    /// `message_start`, 2 output tokens at `message_delta`, which carries
    /// `stop_reason` (by default `tool_use` with a tool call, else `end_turn`).
    fn streamed_reply(blocks: &[serde_json::Value], stop_reason: Option<&str>) -> String {
        let mut events = vec![
            serde_json::json!({"type":"message_start","message":{"id":scripted_message_id("msg_record"),"type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}}),
        ];
        for (index, block) in blocks.iter().enumerate() {
            if block["type"] == "tool_use" {
                events.push(serde_json::json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":block["id"],"name":block["name"],"input":{}}}));
                events.push(serde_json::json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":block["input"].to_string()}}));
            } else if block["type"] == "text" {
                events.push(serde_json::json!({"type":"content_block_start","index":index,"content_block":{"type":"text","text":""}}));
                events.push(serde_json::json!({"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":block["text"]}}));
            } else if block["type"] == "thinking" {
                // As the API streams it: empty at the start, the text (when
                // there is any) in deltas, then the signature.
                events.push(serde_json::json!({"type":"content_block_start","index":index,"content_block":{"type":"thinking","thinking":"","signature":""}}));
                if block["thinking"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty())
                {
                    events.push(serde_json::json!({"type":"content_block_delta","index":index,"delta":{"type":"thinking_delta","thinking":block["thinking"]}}));
                }
                let signature = block["signature"].as_str().unwrap_or_default();
                events.push(serde_json::json!({"type":"content_block_delta","index":index,"delta":{"type":"signature_delta","signature":signature}}));
            } else {
                events.push(serde_json::json!({"type":"content_block_start","index":index,"content_block":block}));
            }
            events.push(serde_json::json!({"type":"content_block_stop","index":index}));
        }
        let stop_reason =
            stop_reason.unwrap_or(if blocks.iter().any(|block| block["type"] == "tool_use") {
                "tool_use"
            } else {
                "end_turn"
            });
        events.push(serde_json::json!({"type":"message_delta","delta":{"stop_reason":stop_reason,"stop_sequence":null},"usage":{"output_tokens":2}}));
        events.push(serde_json::json!({"type":"message_stop"}));
        events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect()
    }

    /// The text of the last user text block in a Messages request that is not
    /// a `<system-reminder>`-style wrapper: the prompt it answers.
    fn last_user_text(request: &serde_json::Value) -> String {
        request["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter(|message| message["role"] == "user")
            .flat_map(|message| match &message["content"] {
                serde_json::Value::String(text) => vec![text.clone()],
                serde_json::Value::Array(blocks) => blocks
                    .iter()
                    .rev()
                    .filter_map(|block| block["text"].as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            })
            .find(|text| !text.starts_with('<'))
            .unwrap_or_default()
    }

    /// Whether `blocks` holds `run`, consecutive and in order.
    fn holds_run(blocks: &[serde_json::Value], run: &[serde_json::Value]) -> bool {
        blocks.windows(run.len()).any(|window| window == run)
    }

    /// The request's last user message as blocks (a string is one text
    /// block), without the cache markers the request adds.
    fn last_user_blocks(request: &serde_json::Value) -> Vec<serde_json::Value> {
        let content = request["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .rev()
                    .find(|message| message["role"] == "user")
            })
            .map(|message| message["content"].clone())
            .unwrap_or_default();
        match content {
            serde_json::Value::String(text) => {
                vec![serde_json::json!({"type": "text", "text": text})]
            }
            serde_json::Value::Array(blocks) => blocks
                .into_iter()
                .map(|mut block| {
                    if let Some(block) = block.as_object_mut() {
                        block.remove("cache_control");
                    }
                    block
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The last text block of the request's last user message, a prompt
    /// that is itself tagged (`<teammate-message>`, `<system-reminder>`)
    /// included — [`last_user_text`] skips those.
    fn last_user_block(request: &serde_json::Value) -> String {
        request["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .rev()
                    .find(|message| message["role"] == "user")
            })
            .map(|message| match &message["content"] {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Array(blocks) => blocks
                    .iter()
                    .rev()
                    .find_map(|block| block["text"].as_str().map(str::to_string))
                    .unwrap_or_default(),
                _ => String::new(),
            })
            .unwrap_or_default()
    }

    /// The `request-id` header [`spawn_scripted_messages_api`] answers a
    /// streamed reply with.
    const SCRIPTED_REQUEST_ID: &str = "req_scripted_stream";

    /// [`spawn_messages_api`] with the reply to each request's JSON body
    /// chosen by `reply`.
    fn spawn_scripted_messages_api(
        runtime: &tokio::runtime::Runtime,
        reply: impl Fn(&serde_json::Value) -> ApiReply + Send + Sync + 'static,
    ) -> (Vec<EnvVarGuard>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let address = listener.local_addr().unwrap();
        let guards = vec![
            EnvVarGuard::set("ANTHROPIC_BASE_URL", format!("http://{address}")),
            EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test-print-record"),
            EnvVarGuard::set("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
            EnvVarGuard::set("DISABLE_AUTO_COMPACT", "1"),
        ];
        let server = runtime.spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut request = Vec::new();
                let header_end = loop {
                    let mut buffer = [0; 4096];
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                while request.len() - header_end < length {
                    let mut buffer = [0; 4096];
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                let body = serde_json::from_slice::<serde_json::Value>(
                    &request[header_end..header_end + length],
                )
                .unwrap_or_default();
                let message_start = serde_json::json!({"type":"message_start","message":{"id":scripted_message_id("msg_stall"),"type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":10,"output_tokens":0}}});
                let mut answer = reply(&body);
                let answer = loop {
                    answer = match answer {
                        ApiReply::AfterQueued(value, then) => {
                            let changes =
                                crate::utils::message_queue_manager::subscribe_to_command_queue();
                            while !crate::utils::message_queue_manager::get_command_queue()
                                .iter()
                                .any(|command| command.value == value)
                            {
                                let _ = changes.recv().await;
                            }
                            *then
                        }
                        ApiReply::AfterInputTaken(input, then) => {
                            while !input.is_empty() {
                                tokio::task::yield_now().await;
                            }
                            *then
                        }
                        ApiReply::AfterSignal(signal, then) => {
                            let _ = signal.recv().await;
                            *then
                        }
                        ready => break ready,
                    };
                };
                let (reply, stall) = match answer {
                    ApiReply::StallInTextBlock(text, then) => (
                        None,
                        Some((
                            vec![
                                message_start,
                                serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                                serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
                            ],
                            then,
                        )),
                    ),
                    ApiReply::StallAfterThinking(thinking, then) => (
                        None,
                        Some((
                            vec![
                                message_start,
                                serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
                                serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":thinking}}),
                                serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_stall"}}),
                                serde_json::json!({"type":"content_block_stop","index":0}),
                            ],
                            then,
                        )),
                    ),
                    other => (Some(other), None),
                };
                if let Some((events, then)) = stall {
                    let body = events
                        .iter()
                        .map(|event| {
                            format!(
                                "event: {}\ndata: {event}\n\n",
                                event["type"].as_str().unwrap()
                            )
                        })
                        .collect::<String>();
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = stream.flush().await;
                    then();
                    // Held open until the client drops it; the next
                    // request is accepted meanwhile.
                    tokio::spawn(async move {
                        let mut sink = [0; 256];
                        while matches!(stream.read(&mut sink).await, Ok(count) if count > 0) {}
                    });
                    continue;
                }
                let response = match reply.expect("a stall answered above") {
                    reply @ (ApiReply::Text(_) | ApiReply::Blocks(_) | ApiReply::Stopped(..)) => {
                        let (blocks, stop_reason) = match reply {
                            ApiReply::Text(text) => {
                                (vec![serde_json::json!({"type": "text", "text": text})], None)
                            }
                            ApiReply::Blocks(blocks) => (blocks, None),
                            ApiReply::Stopped(blocks, stop_reason) => (blocks, Some(stop_reason)),
                            ApiReply::Status(_)
                            | ApiReply::StallInTextBlock(..)
                            | ApiReply::StallAfterThinking(..)
                            | ApiReply::AfterQueued(..)
                            | ApiReply::AfterInputTaken(..)
                            | ApiReply::AfterSignal(..) => unreachable!(),
                        };
                        let body = streamed_reply(&blocks, stop_reason);
                        // The API's response header, which CC puts on each
                        // streamed assistant (`claude.ts:2201`).
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nrequest-id: {SCRIPTED_REQUEST_ID}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    ApiReply::Status(status) => {
                        let body = serde_json::json!({"type":"error","error":{"type":"api_error","message":"scripted failure"}}).to_string();
                        format!(
                            "HTTP/1.1 {status} Scripted\r\nContent-Type: application/json\r\nretry-after: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    ApiReply::StallInTextBlock(..)
                    | ApiReply::StallAfterThinking(..)
                    | ApiReply::AfterQueued(..)
                    | ApiReply::AfterInputTaken(..)
                    | ApiReply::AfterSignal(..) => unreachable!(),
                };
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        (guards, server)
    }

    fn hook_inputs(marker: &std::path::Path) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(marker).unwrap_or_default();
        serde_json::Deserializer::from_str(&text)
            .into_iter::<serde_json::Value>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn headless_engine(resume_seed: Option<QueryEngineResumeSeed>) -> QueryEngine {
        QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        })
    }

    /// CC `QueryEngine.ts:425` hands the SDK message's own id to
    /// `processUserInput`, so the submitted message keeps it
    /// (`createUserMessage`'s `uuid || randomUUID()`, `messages.ts:513`).
    #[test]
    fn the_sdk_messages_id_is_the_submitted_messages_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("sdk-uuid");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        let sdk_id = uuid::Uuid::new_v4().to_string();
        let mut engine = headless_engine(None);
        let outcome = runtime.block_on(engine.submit_message(
            "hello".to_string(),
            Some(crate::query_engine::QueryEngineReplayInput {
                uuid: Some(sdk_id.clone()),
                is_meta: false,
            }),
        ));
        server.abort();
        if let Err(error) = outcome {
            panic!("the turn failed: {error}");
        }

        let submitted = engine
            .get_messages()
            .iter()
            .find_map(|message| match message {
                crate::types::message::Message::User(user)
                    if user.content
                        == vec![crate::types::message::UserContent::Text("hello".into())] =>
                {
                    Some(user.uuid.clone())
                }
                _ => None,
            });
        assert_eq!(submitted, Some(sdk_id));
    }

    /// CC's MCP prompt is a prompt command (`client.ts:2073-2093`), so the
    /// headless ask runs it through `getMessagesForPromptSlashCommand`
    /// (`processSlashCommand.tsx:1170-1253`): the loading metadata under the
    /// SDK message's id, the server's prompt as a meta message, then the
    /// command's permissions.
    #[test]
    fn an_mcp_prompt_is_a_prompt_command_in_the_headless_ask_like_official() {
        use crate::services::mcp::client::session_http_fixture::{
            SESSION_NOT_FOUND, SessionHttpFixture,
        };
        use crate::types::message::{Attachment, UserContent};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("mcp-prompt");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        let sdk_id = uuid::Uuid::new_v4().to_string();
        const SERVER: &str = "headless-prompt-fixture";
        let (outcome, history, log) = runtime.block_on(async {
            let mcp_server = SessionHttpFixture::spawn(|_, _| false, SESSION_NOT_FOUND).await;
            let discovery = crate::services::mcp::client::reconnect_mcp_server_impl(
                SERVER,
                &mcp_server.config(),
            )
            .await;
            let mut mcp = crate::state::app_state_store::McpState::default();
            apply_headless_mcp_connection_attempt(&mut mcp, discovery);
            let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
                cli_config: CliConfig::default(),
                schema: None,
                resume_seed: None,
                mcp_state: Some(mcp),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: crate::query_engine::headless_commands_for_tests(),
            });
            let outcome = engine
                .submit_message(
                    format!("/mcp__{SERVER}__daily"),
                    Some(crate::query_engine::QueryEngineReplayInput {
                        uuid: Some(sdk_id.clone()),
                        is_meta: false,
                    }),
                )
                .await;
            crate::services::mcp::client::clear_server_cache(SERVER, None).await;
            (outcome, engine.get_messages().to_vec(), mcp_server.log())
        });
        server.abort();
        if let Err(error) = outcome {
            panic!("the turn failed: {error}");
        }

        assert_eq!(log, ["initialize s1", "prompts/get s1"]);
        let start = history
            .iter()
            .position(|message| matches!(message, Message::User(user) if user.uuid == sdk_id))
            .expect("the loading metadata keeps the SDK message's id");
        let Message::User(metadata) = &history[start] else {
            unreachable!()
        };
        assert_eq!(
            metadata.content,
            vec![UserContent::Text(format!(
                "<command-message>mcp__{SERVER}__daily</command-message>\n<command-name>/mcp__{SERVER}__daily</command-name>"
            ).into())]
        );
        assert!(matches!(
            &history[start + 1],
            Message::User(prompt)
                if prompt.content == vec![UserContent::MetaText("prompt:s1".into())]
        ));
        assert!(matches!(
            &history[start + 2],
            Message::Attachment(attachment)
                if matches!(attachment.attachment, Attachment::CommandPermissions { .. })
        ));
    }

    /// CC `processUserInput.ts:316-344`, `:533-550`, `processSlashCommand.tsx:
    /// 1212-1215`: a block input ending in an MCP prompt's command runs that
    /// prompt with the blocks before the command — resized — leading its
    /// meta message, and the images' metadata message after the command's
    /// messages.
    #[test]
    fn an_mcp_prompt_takes_the_blocks_before_it_like_official() {
        use crate::services::mcp::client::session_http_fixture::{
            SESSION_NOT_FOUND, SessionHttpFixture,
        };
        use crate::types::message::{Attachment, UserContent};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("mcp-prompt-blocks");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        let sdk_id = uuid::Uuid::new_v4().to_string();
        const SERVER: &str = "headless-prompt-blocks";
        let document = serde_json::json!({"type": "document",
            "source": {"type": "url", "url": "https://e.invalid/a.pdf"}});
        let sent_image = crate::utils::image_resizer::png_base64(2500, 500);
        let prompt = crate::utils::process_user_input::PromptValue::Blocks(vec![
            document.clone(),
            serde_json::json!({"type": "image", "source": {"type": "base64",
                "media_type": "image/png", "data": sent_image}}),
            serde_json::json!({"type": "text", "text": format!("/mcp__{SERVER}__daily")}),
        ]);
        let (outcome, history) = runtime.block_on(async {
            let mcp_server = SessionHttpFixture::spawn(|_, _| false, SESSION_NOT_FOUND).await;
            let discovery = crate::services::mcp::client::reconnect_mcp_server_impl(
                SERVER,
                &mcp_server.config(),
            )
            .await;
            let mut mcp = crate::state::app_state_store::McpState::default();
            apply_headless_mcp_connection_attempt(&mut mcp, discovery);
            let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
                cli_config: CliConfig::default(),
                schema: None,
                resume_seed: None,
                mcp_state: Some(mcp),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: crate::query_engine::headless_commands_for_tests(),
            });
            let outcome = engine
                .submit_message(
                    prompt,
                    Some(crate::query_engine::QueryEngineReplayInput {
                        uuid: Some(sdk_id.clone()),
                        is_meta: false,
                    }),
                )
                .await;
            crate::services::mcp::client::clear_server_cache(SERVER, None).await;
            (outcome, engine.get_messages().to_vec())
        });
        server.abort();
        if let Err(error) = outcome {
            panic!("the turn failed: {error}");
        }

        let start = history
            .iter()
            .position(|message| matches!(message, Message::User(user) if user.uuid == sdk_id))
            .unwrap_or_else(|| panic!("{history:#?}"));
        let Message::User(main) = &history[start + 1] else {
            panic!("{history:#?}");
        };
        let [
            UserContent::RawBlock {
                block,
                is_meta: true,
            },
            UserContent::MetaImage { data, .. },
            UserContent::MetaText(text),
        ] = main.content.as_slice()
        else {
            panic!("{:#?}", main.content);
        };
        assert_eq!(*block, document);
        assert_ne!(*data, sent_image, "the image was resized");
        assert_eq!(text, "prompt:s1");
        assert!(matches!(
            &history[start + 2],
            Message::Attachment(attachment)
                if matches!(attachment.attachment, Attachment::CommandPermissions { .. })
        ));
        assert!(
            matches!(
                &history[start + 3],
                Message::User(user) if user.content == vec![UserContent::MetaText(
                    "[Image: original 2500x500, displayed at 2000x400. Multiply coordinates by 1.25 to map to original image.]".to_string().into()
                )]
            ),
            "{history:#?}"
        );
    }

    /// CC `processUserInput.ts:550`: the images' metadata message follows
    /// whatever the command answered with — a `local` command's, awaited
    /// inside `processSlashCommand` (`processSlashCommand.tsx:869-947`), the
    /// port's deferred `/compact` included. Here the compaction fails (there
    /// is nothing to compact), its error rows come first — the command's row
    /// led by the (resized) image before the command text (`:860-867`) —
    /// then the sizes.
    #[test]
    fn a_deferred_commands_messages_precede_the_image_metadata_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("compact-image-metadata");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        let mut engine = headless_engine(None);
        let image = serde_json::json!({"type": "image", "source": {"type": "base64",
            "media_type": "image/png",
            "data": crate::utils::image_resizer::png_base64(2500, 500)}});
        let (resized, _) =
            crate::utils::image_resizer::maybe_resize_and_downsample_image_block(image.clone())
                .unwrap();
        let outcome = runtime.block_on(engine.submit_message(
            crate::utils::process_user_input::PromptValue::Blocks(vec![
                image,
                serde_json::json!({"type": "text", "text": "/compact"}),
            ]),
            None,
        ));
        server.abort();
        outcome.expect("the ask");

        let history = engine.get_messages();
        let stderr = history
            .iter()
            .position(|message| format!("{message:?}").contains("<local-command-stderr>"))
            .unwrap_or_else(|| panic!("the compaction's error rows: {history:#?}"));
        let command_row = history
            .iter()
            .position(|message| {
                matches!(message, Message::User(user)
                    if format!("{:?}", user.content).contains("<command-name>/compact"))
            })
            .unwrap_or_else(|| panic!("the command row: {history:#?}"));
        assert!(command_row < stderr, "{history:#?}");
        let Message::User(command_row) = &history[command_row] else {
            unreachable!()
        };
        assert!(
            matches!(
                command_row.content.as_slice(),
                [
                    crate::types::message::UserContent::Image { data, .. },
                    crate::types::message::UserContent::Text(text),
                ] if *data == resized["source"]["data"] && text.starts_with("<command-name>/compact")
            ),
            "{:#?}",
            command_row.content
        );
        let last = history.len() - 1;
        assert!(stderr < last, "{history:#?}");
        assert!(
            matches!(
                &history[last],
                Message::User(user) if user.content == vec![
                    crate::types::message::UserContent::MetaText(
                        "[Image: original 2500x500, displayed at 2000x400. Multiply coordinates by 1.25 to map to original image.]".to_string().into()
                    )
                ]
            ),
            "{history:#?}"
        );
    }

    /// A control_response line answering `request_id` for `toolUseID`.
    fn permission_answer_line(
        request_id: &str,
        subtype: &str,
        response: serde_json::Value,
    ) -> String {
        serde_json::json!({"type": "control_response",
            "response": {"subtype": subtype, "request_id": request_id, "response": response}})
        .to_string()
    }

    /// CC `structuredIO.ts:374-400`: an answer to a pending request settles
    /// it and records its tool use as resolved; a later answer for that tool
    /// use is dropped; any other answer no request waits for goes to the
    /// orphan handler, failures included (the handler decides).
    #[test]
    fn an_answer_no_request_waits_for_goes_to_the_orphan_handler_like_official() {
        let bridge = SdkControlBridge::default();
        let (sender, receiver) = async_channel::bounded(1);
        bridge.register_permission_request_for_test("req-1", "toolu_1", sender);
        let allow =
            serde_json::json!({"behavior": "allow", "updatedInput": {}, "toolUseID": "toolu_1"});
        let taken = process_line(
            Ok(permission_answer_line("req-1", "success", allow.clone())),
            1,
            &bridge,
            false,
        );
        assert!(taken.is_none());
        assert_eq!(receiver.try_recv().unwrap().request_id, "req-1");
        assert!(bridge.is_resolved_tool_use_id("toolu_1"));

        // A duplicate delivery under another request id.
        let duplicate = process_line(
            Ok(permission_answer_line("req-again", "success", allow)),
            2,
            &bridge,
            false,
        );
        assert!(duplicate.is_none());

        for (subtype, response) in [
            (
                "success",
                serde_json::json!({"behavior": "allow", "updatedInput": {}, "toolUseID": "toolu_2"}),
            ),
            ("error", serde_json::Value::Null),
        ] {
            let orphan = process_line(
                Ok(permission_answer_line("req-unknown", subtype, response)),
                3,
                &bridge,
                false,
            );
            assert!(
                matches!(
                    orphan,
                    Some(Ok(StructuredInput::OrphanedPermission(ref answer)))
                        if answer.request_id == "req-unknown" && answer.subtype == subtype
                ),
                "{subtype}"
            );
        }
    }

    /// The transcript line of an assistant message holding one tool use.
    fn tool_use_line(
        id: &str,
        uuid: &str,
        tool_use_id: &str,
        input: serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({"type": "assistant", "uuid": format!("{id}-{uuid}"),
            "parentUuid": format!("{id}-user"), "sessionId": id,
            "timestamp": "2026-10-29T01:00:01Z",
            "message": {"id": format!("msg_{uuid}"), "role": "assistant", "model": "claude",
                "content": [{"type": "tool_use", "id": tool_use_id, "name": "Read", "input": input}]}})
    }

    /// CC `print.ts:5241-5302`: a successful answer naming a tool use the
    /// transcript holds unresolved is queued once as an `orphaned-permission`
    /// command whose value is `[]`, carrying the answer and the transcript
    /// entry; a failure, an answer without a tool use id, one for a tool use
    /// whose result is recorded, one for a tool use the transcript lacks, and
    /// a repeat are not.
    #[test]
    fn an_orphaned_answer_for_an_unresolved_tool_use_is_queued_once_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("orphan-queue");
        std::env::set_current_dir(&fixture.original).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(id.clone(), None);
        crate::utils::session_storage::reset_session_file_pointer();
        let pending = tool_use_line(
            &id,
            "pending",
            "toolu_pending",
            serde_json::json!({"file_path": "/a"}),
        );
        fixture.write_session(
            &id,
            &[
                pending.clone(),
                tool_use_line(
                    &id,
                    "done",
                    "toolu_done",
                    serde_json::json!({"file_path": "/b"}),
                ),
                serde_json::json!({"type": "user", "uuid": format!("{id}-result"),
                    "parentUuid": format!("{id}-done"), "sessionId": id,
                    "timestamp": "2026-10-29T01:00:02Z",
                    "message": {"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": "toolu_done", "content": "b"}]}}),
            ],
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, _input, _output) = headless_session(CliConfig::default());
        let answer = |subtype: &str, tool_use_id: Option<&str>| ControlResponseInput {
            request_id: "req-gone".to_string(),
            subtype: subtype.to_string(),
            response: Some(match tool_use_id {
                Some(tool_use_id) => serde_json::json!({"behavior": "allow",
                    "updatedInput": {"file_path": "/a"}, "toolUseID": tool_use_id}),
                None => serde_json::json!({"behavior": "allow", "updatedInput": {}}),
            }),
            error: None,
        };
        runtime.block_on(async {
            for (subtype, tool_use_id) in [
                ("error", Some("toolu_pending")),
                ("success", None),
                ("success", Some("")),
                ("success", Some("toolu_done")),
                ("success", Some("toolu_missing")),
            ] {
                assert!(
                    !session
                        .input
                        .take_orphaned_permission(answer(subtype, tool_use_id))
                        .await,
                    "{subtype} {tool_use_id:?}"
                );
            }
            assert!(queue::get_command_queue().is_empty());

            assert!(
                session
                    .input
                    .take_orphaned_permission(answer("success", Some("toolu_pending")))
                    .await
            );
            let queued = queue::get_command_queue();
            assert_eq!(queued.len(), 1);
            assert_eq!(queued[0].mode, "orphaned-permission");
            assert_eq!(queued[0].value_blocks, Some(Vec::new()));
            let orphaned = queued[0].orphaned_permission.as_ref().unwrap();
            assert_eq!(orphaned.permission_result["toolUseID"], "toolu_pending");
            assert_eq!(orphaned.assistant_message["uuid"], pending["uuid"]);
            assert_eq!(orphaned.assistant_message["message"], pending["message"]);

            // A repeated delivery is not queued again.
            assert!(
                !session
                    .input
                    .take_orphaned_permission(answer("success", Some("toolu_pending")))
                    .await
            );
            assert_eq!(queue::get_command_queue().len(), 1);
        });
        queue::reset_command_queue();
    }

    /// A session whose transcript holds `pending`, unresolved, in which the
    /// host's `answer` for `toolu_orphan` arrives with no request waiting:
    /// the requests the API received and what was written.
    fn ask_orphaned_permission(
        runtime: &tokio::runtime::Runtime,
        fixture: &PrintResumeFixture,
        pending: &serde_json::Value,
        answer: serde_json::Value,
    ) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
        use crate::utils::message_queue_manager as queue;
        let id = uuid::Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(id.clone(), None);
        crate::utils::session_storage::reset_session_file_pointer();
        let mut pending = pending.clone();
        pending["uuid"] = serde_json::json!(format!("{id}-pending"));
        pending["parentUuid"] = serde_json::json!(format!("{id}-user"));
        pending["sessionId"] = serde_json::json!(id);
        fixture.write_session(&id, &[pending]);
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig::default());
        let taken = process_line(
            Ok(permission_answer_line("req-gone", "success", answer)),
            1,
            &SdkControlBridge::default(),
            false,
        )
        .expect("the answer reaches the stdin loop");
        assert!(take_on_arrival(
            &taken,
            &session.engine_control,
            &session.suggestion
        ));
        input.try_send(taken).unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        queue::reset_command_queue();
        outcome.unwrap();
        let requests = requests.lock().unwrap().clone();
        (requests, written(&output))
    }

    /// The tool result for `toolu_orphan` in the first request.
    fn orphan_tool_result(requests: &[serde_json::Value]) -> serde_json::Value {
        requests[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
            .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "toolu_orphan")
            .unwrap_or_else(|| panic!("{requests:#?}"))
    }

    /// CC `queryHelpers.ts:279-285`: the tool runs on the host's answer
    /// alone — a deny refuses a Read the rules would allow, with the
    /// answer's message.
    #[test]
    fn an_orphaned_deny_refuses_a_tool_the_rules_allow_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (fixture, runtime) = session_fixture("orphan-deny");
        let target = fixture.original.join("allowed.txt");
        std::fs::write(&target, "readable content\n").unwrap();
        let pending = tool_use_line(
            "",
            "pending",
            "toolu_orphan",
            serde_json::json!({"file_path": target.display().to_string()}),
        );
        let (requests, _) = ask_orphaned_permission(
            &runtime,
            &fixture,
            &pending,
            serde_json::json!({"behavior": "deny", "message": "the host says no",
                "toolUseID": "toolu_orphan"}),
        );
        assert_eq!(requests.len(), 1, "{requests:#?}");
        let result = orphan_tool_result(&requests);
        assert_eq!(result["is_error"], true, "{result:#}");
        assert!(
            result.to_string().contains("the host says no"),
            "{result:#}"
        );
        assert!(!requests[0].to_string().contains("readable content"));
    }

    /// And an allow runs a tool the rules would refuse here: a Write, which
    /// default mode asks for and print with no permission tool refuses.
    #[test]
    fn an_orphaned_allow_runs_a_tool_the_rules_refuse_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let (fixture, runtime) = session_fixture("orphan-allow");
        let target = fixture.original.join("written.txt");
        let input = serde_json::json!({"file_path": target.display().to_string(),
            "content": "written by the orphan\n"});
        let mut pending = tool_use_line("", "pending", "toolu_orphan", input.clone());
        pending["message"]["content"][0]["name"] = serde_json::json!("Write");
        let (requests, _) = ask_orphaned_permission(
            &runtime,
            &fixture,
            &pending,
            serde_json::json!({"behavior": "allow", "updatedInput": input,
                "toolUseID": "toolu_orphan"}),
        );
        assert_eq!(requests.len(), 1, "{requests:#?}");
        let result = orphan_tool_result(&requests);
        assert_ne!(result["is_error"], true, "{result:#}");
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "written by the orphan\n"
        );
    }

    /// CC `print.ts:2764-2778` → `QueryEngine.ts:397-408` →
    /// `queryHelpers.ts:224-342`: an answer the host sends after this process
    /// stopped waiting runs the tool use the transcript holds unresolved — a
    /// Read, with the answer's input — before the empty prompt it was queued
    /// with is asked: the SDK hears the assistant message
    /// (`{...message, session_id, parent_tool_use_id: null}`) and the tool's
    /// result, and the request carries the tool use and its result.
    #[test]
    fn an_orphaned_permission_runs_its_tool_use_before_the_ask_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let (fixture, runtime) = session_fixture("orphan-runs");
        let id = uuid::Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(id.clone(), None);
        crate::utils::session_storage::reset_session_file_pointer();
        let target = fixture.original.join("orphan.txt");
        std::fs::write(&target, "orphan content\n").unwrap();
        let other = fixture.original.join("other.txt");
        std::fs::write(&other, "other content\n").unwrap();
        // The model asked to read `other.txt`; the host answers with
        // `orphan.txt` as the input.
        let pending = tool_use_line(
            &id,
            "pending",
            "toolu_orphan",
            serde_json::json!({"file_path": other.display().to_string()}),
        );
        fixture.write_session(&id, &[pending.clone()]);
        // The PreToolUse hook sees the tool use as run, the answer's input in
        // it (`finalToolUseBlock`, `queryHelpers.ts:271-274`).
        let hook_input = fixture.root.join("pre-tool-use.json");
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "PreToolUse": [{
                        "matcher": "Read",
                        "hooks": [{"type": "command",
                            "command": format!("cat > '{}'", hook_input.display())}],
                    }],
                })),
                ..Default::default()
            },
            None,
            false,
        );
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig::default());
        let bridge = SdkControlBridge::default();
        let taken = process_line(
            Ok(permission_answer_line(
                "req-gone",
                "success",
                serde_json::json!({"behavior": "allow",
                    "updatedInput": {"file_path": target.display().to_string()},
                    "toolUseID": "toolu_orphan"}),
            )),
            1,
            &bridge,
            false,
        )
        .expect("the answer reaches the stdin loop");
        assert!(take_on_arrival(
            &taken,
            &session.engine_control,
            &session.suggestion
        ));
        input.try_send(taken).unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        queue::reset_command_queue();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        // The tool use once, then its result, read with the answer's input.
        let blocks = requests[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
            .collect::<Vec<_>>();
        let tool_use = blocks
            .iter()
            .position(|block| block["type"] == "tool_use" && block["id"] == "toolu_orphan");
        let tool_result = blocks.iter().position(|block| {
            block["type"] == "tool_result" && block["tool_use_id"] == "toolu_orphan"
        });
        assert!(
            matches!((tool_use, tool_result), (Some(used), Some(result)) if used < result),
            "{blocks:#?}"
        );
        assert_eq!(
            blocks
                .iter()
                .filter(|block| block["type"] == "tool_use" && block["id"] == "toolu_orphan")
                .count(),
            1
        );
        let messages = requests[0]["messages"].to_string();
        assert!(messages.contains("orphan content"), "{messages}");
        assert!(!messages.contains("other content"), "{messages}");
        let hook_input: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&hook_input).unwrap()).unwrap();
        assert_eq!(
            hook_input["tool_input"]["file_path"],
            serde_json::json!(target.display().to_string())
        );

        let written = written(&output);
        let assistant = written
            .iter()
            .position(|value| value["type"] == "assistant" && value["uuid"] == pending["uuid"])
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert_eq!(
            written[assistant]["session_id"],
            serde_json::json!(crate::bootstrap::state::get_session_id())
        );
        assert_eq!(
            written[assistant]["parent_tool_use_id"],
            serde_json::Value::Null
        );
        assert_eq!(written[assistant]["message"], pending["message"]);
        let result = written
            .iter()
            .position(|value| value["type"] == "user" && value.to_string().contains("toolu_orphan"))
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(assistant < result, "{written:#?}");
        assert_eq!(
            written[result]["parent_tool_use_id"],
            serde_json::Value::Null
        );
        // Before the input is processed and the query starts: ahead of the
        // session's `system/init` (`QueryEngine.ts:397-408`, `:540-560`).
        let init = written
            .iter()
            .position(|value| value["type"] == "system" && value["subtype"] == "init")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(result < init, "{written:#?}");

        // The transcript holds the assistant message once, the tool's
        // result chained to it.
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        let rows = crate::utils::json::parse_jsonl(
            &std::fs::read(crate::utils::session_storage::get_session_file_path(
                &fixture.original.display().to_string(),
                &id,
            ))
            .unwrap(),
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row["uuid"] == pending["uuid"])
                .count(),
            1,
            "{rows:#?}"
        );
        let recorded_result = rows
            .iter()
            .find(|row| {
                row["type"] == "user"
                    && row["message"]["content"][0]["tool_use_id"] == "toolu_orphan"
            })
            .unwrap_or_else(|| panic!("{rows:#?}"));
        assert_eq!(recorded_result["parentUuid"], pending["uuid"]);
    }

    /// CC runs SessionStart in `loadInitialMessages`, never in the
    /// QueryEngine: 'resume' inside `loadConversationForResume`
    /// (`conversationRecovery.ts:565`) with the resumed session's ID, a fork's
    /// too, its messages ending the loaded conversation; 'startup' for a fresh
    /// session with no agent type and no model (`print.ts:5193-5196`). The
    /// `initialUserMessage` either one sets is taken once
    /// (`print.ts:697-705`).
    #[test]
    fn headless_session_start_runs_where_official_load_initial_messages_runs_it() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("session-start");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let marker = fixture.root.join("hook-inputs.jsonl");
        capture_session_start_hooks(
            &marker,
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"hook context","initialUserMessage":"hook prompt"}}"#,
        );
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(&id, &[]);
        let resume = |fork_session: bool| {
            load_headless_resume(
                &CliConfig {
                    resume: Some(id.clone()),
                    fork_session,
                    ..CliConfig::default()
                },
                "text",
            )
            .unwrap()
            .unwrap()
        };
        let fork_seed = resume(true);
        let seed = resume(false);

        assert_eq!(
            hook_inputs(&marker)
                .iter()
                .map(|input| (input["source"].clone(), input["session_id"].clone()))
                .collect::<Vec<_>>(),
            vec![(serde_json::json!("resume"), serde_json::json!(id)); 2]
        );
        for seed in [&fork_seed, &seed] {
            assert!(matches!(
                seed.processed().unwrap().messages.last(),
                Some(crate::types::message::Message::Attachment(hook))
                    if hook.attachment_type() == "hook_additional_context"
            ));
        }
        drop(fork_seed);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        // The resumed engine's first submit runs none; a fresh one runs
        // 'startup' once.
        for (seed, hooks_after) in [(Some(seed), 2), (None, 3)] {
            let mut engine = headless_engine(seed);
            if let Err(error) =
                runtime.block_on(engine.submit_message("next question".to_string(), None))
            {
                panic!("the turn failed: {error}");
            }
            assert_eq!(hook_inputs(&marker).len(), hooks_after);
            assert_eq!(
                crate::utils::session_start::take_initial_user_message(),
                None
            );
        }
        server.abort();

        let inputs = hook_inputs(&marker);
        assert_eq!(
            (
                inputs[2]["source"].as_str(),
                inputs[2].get("agent_type"),
                inputs[2].get("model")
            ),
            (Some("startup"), None, None)
        );
    }

    /// `print.ts:5080-5103` tests the load after `loadConversationForResume`
    /// appended the SessionStart('resume') output, so a `.jsonl` file without
    /// a chain resumes when a hook adds a message and is an error otherwise.
    #[test]
    fn headless_jsonl_resume_counts_the_resume_hooks_output_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("jsonl-hooks");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let jsonl = fixture.root.join("elsewhere.jsonl");
        std::fs::write(
            &jsonl,
            format!(
                "{}\n",
                serde_json::json!({"type": "custom-title", "sessionId": "s", "customTitle": "t"})
            ),
        )
        .unwrap();
        let config = CliConfig {
            resume: Some(jsonl.display().to_string()),
            ..CliConfig::default()
        };

        let without_hooks = load_headless_resume(&config, "text");
        capture_session_start_hooks(
            &fixture.root.join("hook-inputs.jsonl"),
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"hook context"}}"#,
        );
        let with_hooks = load_headless_resume(&config, "text").unwrap().unwrap();

        assert!(without_hooks.is_err());
        // The JSON hook's own `hook_success` (`hooks.ts:710-735`), then the
        // context (`sessionStart.ts:162-172`).
        let messages = &with_hooks.processed().unwrap().messages;
        assert_eq!(
            messages
                .iter()
                .map(|message| match message {
                    crate::types::message::Message::Attachment(hook) => hook.attachment_type(),
                    _ => "other",
                })
                .collect::<Vec<_>>(),
            ["hook_success", "hook_additional_context"]
        );
    }

    audience_tests!(#[test] fn headless_resume_records_the_seeded_conversation_like_official);

    /// CC's first `ask` records the whole `mutableMessages`
    /// (`QueryEngine.ts:450-452`, `recordTranscript` skipping what the file
    /// has, `sessionStorage.ts:1408-1449`): a resumed session gets the
    /// resume hooks' message and the deserialization's `NO_RESPONSE_REQUESTED`
    /// sentinel written once, chained after its last row, then the new turn.
    /// External builds keep a hook's context only with
    /// `CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT` (`:4351-4367`).
    fn headless_resume_records_the_seeded_conversation_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("record-seed");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _save_hook_context = EnvVarGuard::set("CLAUDE_CODE_SAVE_HOOK_ADDITIONAL_CONTEXT", "1");
        capture_session_start_hooks(
            &fixture.root.join("hook-inputs.jsonl"),
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"hook context"}}"#,
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        // One user row: the deserialization appends the sentinel after it.
        let id = uuid::Uuid::new_v4().to_string();
        let path = fixture.write_session(&id, &[]);
        let seed = load_headless_resume(
            &CliConfig {
                resume: Some(id.clone()),
                ..CliConfig::default()
            },
            "text",
        )
        .unwrap()
        .unwrap();
        let mut engine = headless_engine(Some(seed));
        let outcome = runtime.block_on(engine.submit_message("next question".to_string(), None));
        server.abort();
        if let Err(error) = outcome {
            panic!("the turn failed: {error}");
        }
        // The turn leaves its writes queued (no eager flush); the exit
        // cleanup would drain them.
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();

        let rows = crate::utils::json::parse_jsonl(&std::fs::read(&path).unwrap())
            .into_iter()
            .filter(|row| row.get("uuid").is_some() && row["type"] != "file-history-snapshot")
            .collect::<Vec<_>>();
        let text = |row: &serde_json::Value| {
            let content = &row["message"]["content"];
            content
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| content[0]["text"].as_str().unwrap_or_default().to_string())
        };
        let shape = rows
            .iter()
            .map(|row| {
                let kind = row["attachment"]["type"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| row["type"].as_str().unwrap().to_string());
                let label = if row["type"] == "attachment" {
                    String::new()
                } else {
                    text(row)
                };
                (kind, label)
            })
            .collect::<Vec<_>>();
        let owned = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(kind, label)| (kind.to_string(), label.to_string()))
                .collect::<Vec<_>>()
        };
        // An internal build also keeps the JSON hook's own `hook_success`
        // (`isLoggableMessage` withholds only from external builds).
        let mut expected = vec![
            ("user", "resume me"),
            ("assistant", crate::utils::messages::NO_RESPONSE_REQUESTED),
        ];
        if crate::utils::build_profile::build_audience().is_internal() {
            expected.push(("hook_success", ""));
        }
        expected.extend([
            ("hook_additional_context", ""),
            ("user", "next question"),
            ("assistant", "Done."),
        ]);
        assert_eq!(shape, owned(&expected));
        // Each row is chained to the one before it.
        for pair in rows.windows(2) {
            assert_eq!(pair[1]["parentUuid"], pair[0]["uuid"], "{:?}", pair[1]);
        }
    }

    /// CC's QueryEngine records the user's message before the request
    /// (`QueryEngine.ts:450-463`) and every assistant/user message as it
    /// arrives, from a `messages` copy that never receives the turn's system
    /// messages (`:434`, `:897-916`). The next ask's copy does hold them, so
    /// its first record writes a retry's `api_error` row under the prompt
    /// and the next prompt under that row: the reply becomes a dead branch.
    /// Measured on 2.1.88 (QE census §5 item 2) and kept as CC has it. The
    /// file is read as each request arrives, flushed by
    /// `CLAUDE_CODE_EAGER_FLUSH` before the request goes out.
    #[test]
    fn headless_turns_record_as_they_go_and_fork_after_a_retry_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("record-as-they-go");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _eager = EnvVarGuard::set("CLAUDE_CODE_EAGER_FLUSH", "1");
        let id = uuid::Uuid::new_v4().to_string();
        crate::bootstrap::state::switch_session(id.clone(), None);
        crate::utils::session_storage::reset_session_file_pointer();
        let path = crate::utils::session_storage::get_session_file_path(
            &fixture.original.display().to_string(),
            &id,
        );
        let read_rows = {
            let path = path.clone();
            move || {
                std::fs::read(&path)
                    .map(|bytes| crate::utils::json::parse_jsonl(&bytes))
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|row| {
                        row.get("uuid").is_some() && row["type"] != "file-history-snapshot"
                    })
                    .collect::<Vec<_>>()
            }
        };
        let label = |row: &serde_json::Value| {
            let content = &row["message"]["content"];
            let text = content
                .as_str()
                .or_else(|| content[0]["text"].as_str())
                .unwrap_or_default();
            match row["subtype"].as_str() {
                Some(subtype) => format!("system {subtype}"),
                None => format!("{} {text}", row["type"].as_str().unwrap_or_default()),
            }
        };
        // Each request: its prompt, the messages it carried, and the file
        // when it arrived.
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, {
            let requests = requests.clone();
            let read_rows = read_rows.clone();
            move |body| {
                let prompt = last_user_text(body);
                let mut requests = requests.lock().unwrap();
                let first_attempt = !requests
                    .iter()
                    .any(|(seen, _, _): &(String, String, Vec<String>)| *seen == prompt);
                let on_disk = read_rows().iter().map(label).collect::<Vec<_>>();
                requests.push((prompt.clone(), body["messages"].to_string(), on_disk));
                match prompt.as_str() {
                    "Q1" if first_attempt => ApiReply::Status(500),
                    "Q1" => ApiReply::Text("A1".to_string()),
                    "Q2" => ApiReply::Text("A2".to_string()),
                    _ => ApiReply::Text("Done.".to_string()),
                }
            }
        });
        let mut engine = headless_engine(None);
        for prompt in ["Q1", "Q2"] {
            if let Err(error) = runtime.block_on(engine.submit_message(prompt.to_string(), None)) {
                panic!("the {prompt} turn failed: {error}");
            }
        }
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        server.abort();
        let rows = read_rows();

        let requests = requests.lock().unwrap();
        let on_arrival = requests
            .iter()
            .map(|(prompt, _, on_disk)| (prompt.as_str(), on_disk.clone()))
            .collect::<Vec<_>>();
        let owned = |labels: &[&str]| labels.iter().map(|label| label.to_string()).collect();
        assert_eq!(
            on_arrival,
            vec![
                // The prompt is on disk before the request.
                ("Q1", owned(&["user Q1"])),
                // The retry's system message stays in memory.
                ("Q1", owned(&["user Q1"])),
                (
                    "Q2",
                    owned(&["user Q1", "assistant A1", "system api_error", "user Q2"])
                ),
            ]
        );
        // The model still sees the whole conversation.
        assert!(requests[2].1.contains("A1"), "{}", requests[2].1);
        let uuid_of = |wanted: &str| {
            rows.iter()
                .find(|row| label(row) == wanted)
                .map(|row| row["uuid"].clone())
                .unwrap_or_else(|| panic!("no {wanted} row in {rows:?}"))
        };
        let parent_of = |wanted: &str| {
            rows.iter()
                .find(|row| label(row) == wanted)
                .map(|row| row["parentUuid"].clone())
                .unwrap()
        };
        assert_eq!(parent_of("assistant A1"), uuid_of("user Q1"));
        assert_eq!(parent_of("system api_error"), uuid_of("user Q1"));
        assert_eq!(parent_of("user Q2"), uuid_of("system api_error"));
        assert_eq!(parent_of("assistant A2"), uuid_of("user Q2"));
        let a1 = uuid_of("assistant A1");
        assert!(
            rows.iter().all(|row| row["parentUuid"] != a1),
            "A1 is the dead branch CC leaves: {rows:?}"
        );
    }

    /// An engine for `config` (its `--json-schema` parsed as print does)
    /// whose every yielded message lands in the returned list.
    fn collecting_engine(
        config: CliConfig,
    ) -> (
        QueryEngine,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = emitted.clone();
        let schema = parse_schema(config.json_schema.as_deref()).unwrap();
        let engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: config,
            schema,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                sink.lock().unwrap().push(message);
            })),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        (engine, emitted)
    }

    fn keys(value: &serde_json::Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    const ERROR_RESULT_KEYS: [&str; 15] = [
        "type",
        "subtype",
        "duration_ms",
        "duration_api_ms",
        "is_error",
        "num_turns",
        "stop_reason",
        "session_id",
        "total_cost_usd",
        "usage",
        "modelUsage",
        "permission_denials",
        "fast_mode_state",
        "uuid",
        "errors",
    ];

    /// The `status` values of the `system/status` lines `setSDKStatus` wrote
    /// (`print.ts:2201-2209`), in order.
    fn sdk_statuses(emitted: &[serde_json::Value]) -> Vec<serde_json::Value> {
        emitted
            .iter()
            .filter(|value| value["type"] == "system" && value["subtype"] == "status")
            .map(|value| value["status"].clone())
            .collect()
    }

    /// A scripted reply for the compaction tests: the first turn's answer,
    /// else a summary (the compaction request carries the compact prompt).
    fn compaction_reply(request: &serde_json::Value) -> ApiReply {
        ApiReply::Text(match last_user_text(request).as_str() {
            "hello" => "Hi there.".to_string(),
            "next" => "Next answer.".to_string(),
            _ => "<summary>The user said hello.</summary>".to_string(),
        })
    }

    audience_tests!(#[test] fn headless_compact_compacts_and_appends_like_official);

    /// CC's headless `/compact` compacts for real (`compact.ts:40-127`, a
    /// `local` command with `supportsNonInteractive`): the ask yields init,
    /// the boundary, the summary (not a replay, synthetic), the command's
    /// stdout and a result with no text (`QueryEngine.ts:556-638`), after the
    /// `setSDKStatus` pair the compaction writes straight to the output —
    /// `compacting` at its start, `null` in its `finally` (`compact.ts:412`,
    /// `:761`; `print.ts:2201-2209`). The post-compact block is
    /// appended, not spliced: the earlier turn stays in the history and
    /// `num_turns` counts it; the transcript's boundary starts a new chain;
    /// the next ask's request reads only past the boundary, one merged user
    /// message (as CC's oracle sends it, Node and Bun). Tool search is pinned
    /// on: behind this 127.0.0.1 mock CC would otherwise turn it off from the
    /// base URL, which the port does not (it follows ENABLE_TOOL_SEARCH
    /// alone). With it on, CC's external request also opens with the
    /// deferred-tool list (`claude.ts:1327-1344`).
    fn headless_compact_compacts_and_appends_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The launch registers the bundled skills before anything reads the
        // command table (`main.tsx:2818-2825`), as it had for CC's oracle.
        crate::skills::bundled::init_bundled_skills();
        let fixture = PrintResumeFixture::new("headless-compact");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _tool_search = EnvVarGuard::set("ENABLE_TOOL_SEARCH", "true");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            compaction_reply(request)
        });
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        // CC's cleanup drops the session-message cache and the queue flushes
        // on a timer, so the first turn is on disk before the compaction.
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        emitted.lock().unwrap().clear();
        let compacted = runtime.block_on(engine.submit_message("/compact".to_string(), None));
        let compact_emitted = std::mem::take(&mut *emitted.lock().unwrap());
        let history_after_compact = engine.get_messages().to_vec();
        let next = runtime.block_on(engine.submit_message("next".to_string(), None));
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        server.abort();
        first.expect("the first turn");
        compacted.expect("the compaction");
        next.expect("the next turn");

        let emitted = compact_emitted;
        let shape = emitted
            .iter()
            .map(|value| {
                format!(
                    "{}/{}",
                    value["type"].as_str().unwrap_or_default(),
                    value["subtype"]
                        .as_str()
                        .or_else(|| value["isReplay"].as_bool().map(|replay| if replay {
                            "replay"
                        } else {
                            "summary"
                        }))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            shape,
            [
                "system/status",
                "system/status",
                "system/init",
                "system/compact_boundary",
                "user/summary",
                "user/replay",
                "result/success"
            ],
            "{emitted:#?}"
        );
        assert_eq!(
            keys(&emitted[0]),
            ["type", "subtype", "status", "session_id", "uuid"]
        );
        assert_eq!(emitted[0]["status"], "compacting");
        assert_eq!(emitted[1]["status"], serde_json::Value::Null);
        assert_eq!(emitted[0]["session_id"], emitted[2]["session_id"]);
        assert_ne!(emitted[0]["uuid"], emitted[1]["uuid"]);
        let emitted = emitted[2..].to_vec();
        assert_eq!(emitted[1]["compact_metadata"]["trigger"], "manual");
        assert_eq!(emitted[2]["isSynthetic"], true);
        // Not verbose: the transcript shortcut follows (`compact.ts:240-242`).
        assert_eq!(
            emitted[3]["message"]["content"],
            "<local-command-stdout>Compacted (ctrl+o to see full summary)</local-command-stdout>"
        );
        assert!(
            history_after_compact.iter().any(|message| matches!(
                message,
                Message::User(user)
                    if user.content == vec![crate::types::message::UserContent::Text("hello".into())]
            )),
            "the earlier turn stays"
        );
        assert_eq!(emitted[4]["result"], "");
        // The first turn's two messages and the five of the post-compact
        // block (boundary, summary, caveat, command, stdout). The internal
        // audience also re-announces the deferred tools after the compaction
        // (`compact.ts:563-571`, a delta gated on the ant user type). CC's
        // external oracle gives 7: its first turn also holds a
        // `skill_listing` attachment for the bundled `update-config` skill.
        // The port collects no first-turn attachments for a QueryEngine turn
        // (`query.rs` gathers them under `QuerySource::Prompt` only; the
        // engine queries as `Sdk`), a gap docs/TODO.md already records; once
        // closed, the external count becomes CC's 7.
        let deferred_tools_delta = history_after_compact.iter().any(|message| {
            matches!(
                message,
                Message::Attachment(attachment) if matches!(
                    attachment.attachment,
                    crate::utils::attachments::Attachment::DeferredToolsDelta { .. }
                )
            )
        });
        assert_eq!(
            deferred_tools_delta,
            crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Prompts,
            )
        );
        assert_eq!(
            emitted[4]["num_turns"],
            if deferred_tools_delta { 7 } else { 6 },
            "{history_after_compact:#?}"
        );

        let next_request = requests.lock().unwrap().last().cloned().unwrap();
        let next_messages = next_request["messages"].as_array().unwrap();
        // Externally the deferred-tool list comes first; the internal
        // audience announces the tools through the delta instead.
        assert_eq!(
            next_messages.len(),
            if deferred_tools_delta { 1 } else { 2 },
            "{next_request:#}"
        );
        assert_eq!(
            next_messages[0]
                .to_string()
                .contains("<available-deferred-tools>"),
            !deferred_tools_delta,
            "{next_request:#}"
        );
        assert!(next_request.to_string().contains("The user said hello."));
        assert!(!next_request.to_string().contains("Hi there."));

        let path = crate::utils::session_storage::get_session_file_path(
            &fixture.original.display().to_string(),
            &crate::bootstrap::state::get_session_id(),
        );
        let rows = crate::utils::json::parse_jsonl(&std::fs::read(&path).unwrap());
        let boundary = rows
            .iter()
            .find(|row| row["subtype"] == "compact_boundary")
            .expect("the boundary is recorded");
        assert_eq!(boundary["parentUuid"], serde_json::Value::Null);
        assert!(boundary["logicalParentUuid"].is_string(), "{boundary}");
    }

    /// Verbose print (`main.tsx:1848`, stream-json requires it) reaches the
    /// command's context (`QueryEngine.ts:353`), so the display text has no
    /// shortcut hint (`compact.ts:240-242`).
    #[test]
    fn verbose_headless_compact_drops_the_shortcut_hint_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("headless-compact-verbose");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, compaction_reply);
        let (mut engine, emitted) = collecting_engine(CliConfig {
            verbose: true,
            ..CliConfig::default()
        });
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        let compacted = runtime.block_on(engine.submit_message("/compact".to_string(), None));
        server.abort();
        first.expect("the first turn");
        compacted.expect("the compaction");

        let emitted = emitted.lock().unwrap().clone();
        assert!(
            emitted.iter().any(|value| value["message"]["content"]
                == "<local-command-stdout>Compacted </local-command-stdout>"),
            "{emitted:#?}"
        );
    }

    /// The local catch answers what `call` threw on stderr, yielded as an
    /// assistant message (`processSlashCommand.tsx:935-946`,
    /// `QueryEngine.ts:584-596`): nothing to compact is thrown before the
    /// try (`compact.ts:48-50`); a failed summary request is wrapped
    /// (`:131-134`).
    #[test]
    fn headless_compact_failures_answer_on_stderr_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("headless-compact-failures");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, |request| {
            if last_user_text(request) == "hello" {
                ApiReply::Text("Hi there.".to_string())
            } else {
                ApiReply::Status(400)
            }
        });
        let assistant_text = |emitted: &[serde_json::Value]| {
            emitted
                .iter()
                .find(|value| value["type"] == "assistant")
                .and_then(|value| value["message"]["content"][0]["text"].as_str())
                .map(str::to_string)
        };

        let (mut empty, emitted) = collecting_engine(CliConfig::default());
        runtime
            .block_on(empty.submit_message("/compact".to_string(), None))
            .expect("the empty compaction answers");
        let emitted_empty = emitted.lock().unwrap().clone();
        assert_eq!(
            assistant_text(&emitted_empty).as_deref(),
            Some("Error: No messages to compact")
        );
        // The caveat, the command row and the stderr row.
        assert_eq!(emitted_empty.last().unwrap()["num_turns"], 2);
        // The command throws before it compacts (`compact.ts:47-51`): no
        // status at all.
        assert!(
            sdk_statuses(&emitted_empty).is_empty(),
            "{emitted_empty:#?}"
        );

        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        emitted.lock().unwrap().clear();
        let failed = runtime.block_on(engine.submit_message("/compact".to_string(), None));
        server.abort();
        first.expect("the first turn");
        failed.expect("the failed compaction answers");
        let text = assistant_text(&emitted.lock().unwrap()).unwrap_or_default();
        assert!(
            text.starts_with("Error: Error during compaction: Error: API Error: 400"),
            "{text}"
        );
        // A failed compaction still ends its status in the `finally`.
        assert_eq!(
            sdk_statuses(&emitted.lock().unwrap()),
            [serde_json::json!("compacting"), serde_json::Value::Null]
        );
    }

    /// An auto-compaction runs inside the query on the ask's context
    /// (`autoCompact.ts` → `compactConversation`), which carries print's
    /// `setSDKStatus`: its status pair goes out mid-turn, after init and
    /// before the compact boundary.
    #[test]
    fn an_auto_compaction_writes_its_status_mid_turn_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("auto-compact-status");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // A threshold this low compacts a first turn of a few dozen tokens,
        // as in CC's oracle; the blocking limit stays where it is.
        let _threshold = EnvVarGuard::set("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "0.001");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, compaction_reply);
        // The scripted API turns auto-compaction off for every other test.
        let _auto_compact = EnvVarGuard::unset("DISABLE_AUTO_COMPACT");
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let asked = runtime.block_on(engine.submit_message(
            "Please read the whole conversation so far and answer at length.".repeat(8),
            None,
        ));
        server.abort();
        asked.expect("the ask");

        let emitted = emitted.lock().unwrap().clone();
        let position = |matches: &dyn Fn(&serde_json::Value) -> bool| {
            emitted
                .iter()
                .position(|value| matches(value))
                .unwrap_or_else(|| panic!("{emitted:#?}"))
        };
        let init = position(&|value| value["subtype"] == "init");
        let compacting = position(&|value| value["status"] == "compacting");
        let boundary = position(&|value| value["subtype"] == "compact_boundary");
        assert!(init < compacting, "{emitted:#?}");
        assert_eq!(emitted[compacting + 1]["subtype"], "status");
        assert_eq!(emitted[compacting + 1]["status"], serde_json::Value::Null);
        assert!(compacting + 1 < boundary, "{emitted:#?}");
        assert_eq!(
            sdk_statuses(&emitted),
            [serde_json::json!("compacting"), serde_json::Value::Null]
        );
    }

    /// CC's headless `/advisor` runs its `call` (`advisor.ts:16-96`, `local`
    /// with `supportsNonInteractive`): its text is the stdout row the ask
    /// yields as an assistant message and the result's text
    /// (`processSlashCommand.tsx:924-934`, `QueryEngine.ts:584-638`). The
    /// command is gated (`canUserConfigureAdvisor`); the table here lifts it.
    #[test]
    fn headless_advisor_answers_with_its_text_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("headless-advisor");
        let mut advisor = crate::commands::advisor::command();
        advisor.is_enabled = None;
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = emitted.clone();
        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                sink.lock().unwrap().push(message);
            })),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: std::sync::Arc::new(vec![advisor]),
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(engine.submit_message("/advisor".to_string(), None))
            .expect("the ask");

        const TEXT: &str =
            "Advisor: not set\nUse \"/advisor <model>\" to enable (e.g. \"/advisor opus\").";
        let emitted = emitted.lock().unwrap().clone();
        assert!(
            emitted.iter().any(|value| value["type"] == "assistant"
                && value["message"]["content"][0]["text"] == TEXT),
            "{emitted:#?}"
        );
        assert_eq!(emitted.last().unwrap()["result"], TEXT);
    }

    /// `interrupt()` aborts the controller a headless compaction runs under
    /// (`QueryEngine.ts:1158-1160`), so one that arrives while the ask starts
    /// cancels it: `compact.ts:125-127` throws `Compaction canceled.`, which
    /// the local catch answers on stderr (`processSlashCommand.tsx:935-946`),
    /// a `local_command` row the ask yields as an assistant message
    /// (`QueryEngine.ts:584-596`).
    #[test]
    fn an_interrupt_cancels_a_headless_compaction_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("headless-compact-abort");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_messages_api(&runtime);
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        emitted.lock().unwrap().clear();
        let control = engine.control_handle();
        control.queue_user();
        control.interrupt();
        let compacted = runtime.block_on(engine.submit_message("/compact".to_string(), None));
        server.abort();
        first.expect("the first turn");
        compacted.expect("the canceled compaction still answers");

        let emitted = emitted.lock().unwrap().clone();
        assert!(
            emitted.iter().any(|value| value["type"] == "assistant"
                && value["message"]["content"][0]["text"] == "Error: Compaction canceled."),
            "{emitted:#?}"
        );
        assert!(
            !engine.get_messages().iter().any(|message| matches!(
                message,
                Message::System(crate::types::message::SystemMessage::CompactBoundary { .. })
            )),
            "nothing was compacted"
        );
        assert_eq!(emitted.last().unwrap()["result"], "");
        // `compactConversation` does not check the signal before it starts:
        // the status goes to `compacting` and back (`compact.ts:412`, `:761`).
        assert_eq!(
            sdk_statuses(&emitted),
            [serde_json::json!("compacting"), serde_json::Value::Null]
        );
    }

    /// An interrupt while the summary request is in flight reaches the
    /// compaction's controller too, and the next ask starts unaborted (CC's
    /// oracle: `Error: Compaction canceled.`, then a normal turn). The
    /// summary request answers 400 after the interrupt, so only the
    /// controller decides the message (`compact.ts:125-127` checks it
    /// first).
    #[test]
    fn an_interrupt_during_a_headless_compaction_cancels_only_it_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("headless-compact-interrupt");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let control = engine.control_handle();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            match last_user_text(request).as_str() {
                "hello" => ApiReply::Text("Hi there.".to_string()),
                "next" => ApiReply::Text("Next answer.".to_string()),
                _ => {
                    control.interrupt();
                    ApiReply::Status(400)
                }
            }
        });
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        emitted.lock().unwrap().clear();
        let compacted = runtime.block_on(engine.submit_message("/compact".to_string(), None));
        let compact_emitted = std::mem::take(&mut *emitted.lock().unwrap());
        let next = runtime.block_on(engine.submit_message("next".to_string(), None));
        server.abort();
        first.expect("the first turn");
        compacted.expect("the canceled compaction still answers");
        next.expect("the next turn");

        assert!(
            compact_emitted
                .iter()
                .any(|value| value["type"] == "assistant"
                    && value["message"]["content"][0]["text"] == "Error: Compaction canceled."),
            "{compact_emitted:#?}"
        );
        assert_eq!(
            sdk_statuses(&compact_emitted),
            [serde_json::json!("compacting"), serde_json::Value::Null]
        );
        let next_emitted = emitted.lock().unwrap().clone();
        let result = next_emitted.last().unwrap();
        assert_eq!(result["subtype"], "success", "{next_emitted:#?}");
        assert_eq!(result["result"], "Next answer.");
    }

    /// An interrupt half-way through the first block, as CC's oracle shows it
    /// (Node and Bun): no assistant is yielded, the turn ends on
    /// `[Request interrupted by user]` with an `error_during_execution`
    /// result, and neither the transcript nor the next ask's request carries
    /// the half-written text (`claude.ts:2434-2451`, `query.ts:1015-1052`).
    /// The interrupt comes once the engine yields the block's `text_delta`
    /// (partial messages on): the stream sends that event before the text
    /// itself, and the query waits on its yield, so the text has reached the
    /// query when the stream is cut.
    #[test]
    fn an_interrupt_mid_block_yields_no_partial_assistant_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("interrupt-mid-block");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let control_slot = std::sync::Arc::new(std::sync::OnceLock::<
            crate::query_engine::QueryEngineControl,
        >::new());
        let sink = emitted.clone();
        let sink_control = control_slot.clone();
        let interrupted = std::sync::atomic::AtomicBool::new(false);
        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: CliConfig {
                include_partial_messages: true,
                ..CliConfig::default()
            },
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                if message["type"] == "stream_event"
                    && message["event"]["delta"]["type"] == "text_delta"
                    && !interrupted.swap(true, std::sync::atomic::Ordering::SeqCst)
                    && let Some(control) = sink_control.get()
                {
                    control.interrupt();
                }
                sink.lock().unwrap().push(message);
            })),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        let _ = control_slot.set(engine.control_handle());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if last_user_text(request) == "next" {
                ApiReply::Text("Next answer.".to_string())
            } else {
                ApiReply::StallInTextBlock("partial words".to_string(), std::sync::Arc::new(|| {}))
            }
        });
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        let first_emitted = std::mem::take(&mut *emitted.lock().unwrap());
        let next = runtime.block_on(engine.submit_message("next".to_string(), None));
        runtime
            .block_on(crate::utils::session_storage::flush_session_storage())
            .unwrap();
        server.abort();
        first.expect("the interrupted turn ends");
        next.expect("the next turn");

        assert!(
            first_emitted
                .iter()
                .any(|value| value["type"] == "stream_event"
                    && value["event"]["delta"]["text"] == "partial words"),
            "the text reached the query: {first_emitted:#?}"
        );
        assert!(
            !first_emitted
                .iter()
                .any(|value| value["type"] == "assistant"),
            "{first_emitted:#?}"
        );
        assert!(
            first_emitted.iter().any(|value| value["type"] == "user"
                && value["message"]["content"]
                    .to_string()
                    .contains(crate::utils::messages::INTERRUPT_MESSAGE)),
            "{first_emitted:#?}"
        );
        assert_eq!(
            first_emitted.last().unwrap()["subtype"],
            "error_during_execution",
            "{first_emitted:#?}"
        );
        let next_request = requests.lock().unwrap().last().cloned().unwrap();
        assert!(
            !next_request.to_string().contains("partial words"),
            "{next_request:#}"
        );
        let path = crate::utils::session_storage::get_session_file_path(
            &fixture.original.display().to_string(),
            &crate::bootstrap::state::get_session_id(),
        );
        let transcript = std::fs::read_to_string(&path).unwrap();
        assert!(!transcript.contains("partial words"), "{transcript}");
    }

    /// An interrupt after a thinking block completed and before any other did
    /// leaves that block's assistant standing alone in the history. CC's
    /// oracle (Node and Bun) sends the next request without it:
    /// `filterOrphanedThinkingOnlyMessages` drops a thinking-only row no other
    /// row with its `message.id` gives content to (`messages.ts:4991-5057`,
    /// applied at `:2311`). The streamed row carries Rust's `MessageIdentity`
    /// envelope, which the filter must not count as content.
    #[test]
    fn an_interrupt_after_a_thinking_block_sends_no_orphaned_thinking_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("interrupt-after-thinking");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let control_slot = std::sync::Arc::new(std::sync::OnceLock::<
            crate::query_engine::QueryEngineControl,
        >::new());
        let sink = emitted.clone();
        let sink_control = control_slot.clone();
        let interrupted = std::sync::atomic::AtomicBool::new(false);
        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                // Once the thinking block's assistant is out, the query holds
                // it: the stream stalls with no further block.
                if message["type"] == "assistant"
                    && message["message"]["content"][0]["type"] == "thinking"
                    && !interrupted.swap(true, std::sync::atomic::Ordering::SeqCst)
                    && let Some(control) = sink_control.get()
                {
                    control.interrupt();
                }
                sink.lock().unwrap().push(message);
            })),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        let _ = control_slot.set(engine.control_handle());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if last_user_text(request) == "next" {
                ApiReply::Text("Next answer.".to_string())
            } else {
                ApiReply::StallAfterThinking("pondering".to_string(), std::sync::Arc::new(|| {}))
            }
        });
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        let first_emitted = std::mem::take(&mut *emitted.lock().unwrap());
        let next = runtime.block_on(engine.submit_message("next".to_string(), None));
        server.abort();
        first.expect("the interrupted turn ends");
        next.expect("the next turn");

        assert!(
            first_emitted
                .iter()
                .any(|value| value["type"] == "assistant"
                    && value["message"]["content"][0]["thinking"] == "pondering"),
            "the thinking block reached the history: {first_emitted:#?}"
        );
        let next_request = requests.lock().unwrap().last().cloned().unwrap();
        let thinking_only = next_request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "assistant")
            .filter(|message| {
                message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().all(|block| {
                        matches!(
                            block["type"].as_str(),
                            Some("thinking" | "redacted_thinking")
                        )
                    })
                })
            })
            .count();
        assert_eq!(thinking_only, 0, "{next_request:#}");
        assert!(
            !next_request.to_string().contains("pondering"),
            "{next_request:#}"
        );
    }

    /// CC `claude.ts:2279-2292`: a response the context window cut off
    /// (`model_context_window_exceeded`, a beta-only stop reason) yields the
    /// `max_output_tokens` error, and the query resumes as from `max_tokens`.
    /// The stream event carries the stop reason as the API sent it.
    #[test]
    fn a_response_the_context_window_cut_off_resumes_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("context-window-exceeded");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let emitted = run_scripted_ask(
            CliConfig {
                include_partial_messages: true,
                ..CliConfig::default()
            },
            move |request| {
                seen.lock().unwrap().push(request.clone());
                if request.to_string().contains("Output token limit hit") {
                    ApiReply::Text("Done.".to_string())
                } else {
                    ApiReply::Stopped(
                        vec![serde_json::json!({"type": "text", "text": "partial"})],
                        "model_context_window_exceeded",
                    )
                }
            },
        );

        assert!(
            emitted.iter().any(|value| value["type"] == "stream_event"
                && value["event"]["delta"]["stop_reason"] == "model_context_window_exceeded"),
            "{emitted:#?}"
        );
        let result = emitted.last().unwrap();
        assert_eq!(result["type"], "result", "{emitted:#?}");
        assert_eq!(result["is_error"], false, "{result:#}");
        assert_eq!(result["result"], "Done.", "{result:#}");
        let resumed = requests.lock().unwrap().last().cloned().unwrap();
        assert!(resumed.to_string().contains("partial"), "{resumed:#}");
    }

    /// CC `QueryEngine.ts:682`: the ask's query takes `--fallback-model` as
    /// its `fallbackModel` parameter. After `MAX_529_RETRIES` overloads
    /// (`withRetry.ts:326-351`) the query switches to it (`query.ts:894-896`).
    #[test]
    fn an_overloaded_model_falls_back_to_the_asks_fallback_model_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("overloaded-fallback");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _all_models = EnvVarGuard::set("FALLBACK_FOR_ALL_PRIMARY_MODELS", "1");
        const FALLBACK: &str = "claude-haiku-4-5-20251001";
        let models = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = models.clone();
        let emitted = run_scripted_ask(
            CliConfig {
                fallback_model: Some(FALLBACK.to_string()),
                ..CliConfig::default()
            },
            move |request| {
                let model = request["model"].as_str().unwrap_or_default().to_string();
                seen.lock().unwrap().push(model.clone());
                if model == FALLBACK {
                    ApiReply::Text("Done.".to_string())
                } else {
                    ApiReply::Status(529)
                }
            },
        );

        let models = models.lock().unwrap().clone();
        assert_eq!(models.len(), 4, "{models:?}");
        assert!(
            models[..3].iter().all(|model| model != FALLBACK),
            "{models:?}"
        );
        assert_eq!(models[3], FALLBACK, "{models:?}");
        let result = emitted.last().unwrap();
        assert_eq!(result["type"], "result", "{emitted:#?}");
        assert_eq!(result["is_error"], false, "{result:#}");
        assert_eq!(result["result"], "Done.", "{result:#}");
    }

    /// CC `query.ts:1223-1255`: three recoveries (`tengu_otk_slot_v1` off by
    /// default, so no escalation), then the withheld error is surfaced.
    #[test]
    fn a_context_window_that_keeps_cutting_off_surfaces_its_error_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("context-window-exhausted");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = requests.clone();
        let emitted = run_scripted_ask(CliConfig::default(), move |_| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ApiReply::Stopped(
                vec![serde_json::json!({"type": "text", "text": "partial"})],
                "model_context_window_exceeded",
            )
        });

        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 4);
        let error = emitted
            .iter()
            .rfind(|value| value["type"] == "assistant")
            .unwrap();
        assert_eq!(
            error["message"]["content"][0]["text"],
            "API Error: The model has reached its context window limit.",
            "{emitted:#?}"
        );
    }

    /// CC `claude.ts:2171-2211` yields every stopped block: a thinking block
    /// that streamed a signature and no text is an assistant of its own,
    /// and the next request carries it back with that signature, ahead of
    /// the text of its response.
    #[test]
    fn a_thinking_block_with_only_a_signature_is_kept_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("signature-only-thinking");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if last_user_text(request) == "next" {
                ApiReply::Text("Next answer.".to_string())
            } else {
                ApiReply::Blocks(vec![
                    serde_json::json!({"type": "thinking", "thinking": "", "signature": "sig_only"}),
                    serde_json::json!({"type": "text", "text": "answer"}),
                ])
            }
        });
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let first = runtime.block_on(engine.submit_message("hello".to_string(), None));
        let next = runtime.block_on(engine.submit_message("next".to_string(), None));
        server.abort();
        first.expect("the first turn");
        next.expect("the next turn");

        let emitted = emitted.lock().unwrap();
        assert!(
            emitted.iter().any(|value| value["type"] == "assistant"
                && value["message"]["content"]
                    == serde_json::json!([{"type": "thinking", "thinking": "", "signature": "sig_only"}])),
            "{emitted:#?}"
        );
        let next_request = requests.lock().unwrap().last().cloned().unwrap();
        let answered = next_request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap_or_else(|| panic!("{next_request:#}"));
        assert_eq!(
            answered["content"][0],
            serde_json::json!({"type": "thinking", "thinking": "", "signature": "sig_only"}),
            "{next_request:#}"
        );
        assert_eq!(answered["content"][1]["text"], "answer", "{next_request:#}");
    }

    /// The same block ahead of a tool call goes back with it in the tool
    /// result's round; a response of that block alone still succeeds, with
    /// an empty result (`queryHelpers.ts:56-68` counts a final thinking
    /// block as an answer).
    #[test]
    fn a_signature_only_thinking_block_goes_back_with_its_tool_call_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("signature-only-thinking-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();
        let thinking =
            serde_json::json!({"type": "thinking", "thinking": "", "signature": "sig_tool"});

        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let reply_thinking = thinking.clone();
        let emitted = run_scripted_ask(CliConfig::default(), move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Read it.".to_string())
            } else {
                ApiReply::Blocks(vec![
                    reply_thinking.clone(),
                    serde_json::json!({
                        "type": "tool_use",
                        "id": "toolu_read_sig",
                        "name": "Read",
                        "input": {"file_path": "README.md"}
                    }),
                ])
            }
        });
        let result = emitted.last().unwrap();
        assert_eq!(result["result"], "Read it.", "{emitted:#?}");
        let tool_round = requests.lock().unwrap().last().cloned().unwrap();
        let called = tool_round["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap_or_else(|| panic!("{tool_round:#}"));
        assert_eq!(called["content"][0], thinking, "{tool_round:#}");
        assert_eq!(
            called["content"][1]["id"], "toolu_read_sig",
            "{tool_round:#}"
        );

        let alone = run_scripted_ask(CliConfig::default(), move |_| {
            ApiReply::Blocks(vec![thinking.clone()])
        });
        let result = alone.last().unwrap();
        assert_eq!(result["subtype"], "success", "{alone:#?}");
        assert_eq!(result["result"], "", "{result:#}");
    }

    /// The `content` blocks of the assistant messages in `emitted`.
    fn emitted_assistant_blocks(emitted: &[serde_json::Value]) -> Vec<serde_json::Value> {
        emitted
            .iter()
            .filter(|message| message["type"] == "assistant")
            .filter_map(|message| message["message"]["content"].as_array())
            .flatten()
            .cloned()
            .collect()
    }

    /// A beta block with no typed assistant content (`compaction`) does not
    /// fail the response: CC keeps it (`claude.ts:2041-2048`) and outputs it
    /// as it came (`queryHelpers.ts:101-117`).
    #[test]
    fn a_beta_only_block_does_not_fail_the_response() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("beta-only-block");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let emitted = run_scripted_ask(CliConfig::default(), |_| {
            ApiReply::Stopped(
                vec![
                    serde_json::json!({"type": "compaction", "content": "earlier turns"}),
                    serde_json::json!({"type": "text", "text": "after"}),
                ],
                "compaction",
            )
        });

        let result = emitted.last().unwrap();
        assert_eq!(result["type"], "result", "{emitted:#?}");
        assert_eq!(result["is_error"], false, "{result:#}");
        assert_eq!(result["result"], "after", "{result:#}");
        assert_eq!(result["stop_reason"], "compaction", "{result:#}");
        assert!(
            emitted_assistant_blocks(&emitted)
                .contains(&serde_json::json!({"type": "compaction", "content": "earlier turns"})),
            "{emitted:#?}"
        );
    }

    /// A block type and a stop reason the SDK's 0.74.0 unions do not list
    /// do not fail the response: TS's SDK hands them on unvalidated, CC
    /// keeps the block (`claude.ts:2041-2048`) and outputs it, and the stop
    /// reason, as they came.
    #[test]
    fn values_the_sdks_unions_do_not_list_do_not_fail_the_response() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("unlisted-values");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let emitted = run_scripted_ask(CliConfig::default(), |_| {
            ApiReply::Stopped(
                vec![
                    serde_json::json!({"type": "advisor_tool_result", "tool_use_id": "t", "content": {"k": 1}}),
                    serde_json::json!({"type": "text", "text": "after"}),
                ],
                "brand_new_reason",
            )
        });

        let result = emitted.last().unwrap();
        assert_eq!(result["type"], "result", "{emitted:#?}");
        assert_eq!(result["is_error"], false, "{result:#}");
        assert_eq!(result["result"], "after", "{result:#}");
        assert_eq!(result["stop_reason"], "brand_new_reason", "{result:#}");
        assert!(
            emitted_assistant_blocks(&emitted).contains(&serde_json::json!(
                {"type": "advisor_tool_result", "tool_use_id": "t", "content": {"k": 1}}
            )),
            "{emitted:#?}"
        );
    }

    /// A kept block goes back to the API on the next turn as it came
    /// (`utils/messages.ts:2241`), and a kept `mcp_tool_use` whose result is
    /// not in its message is stripped first (`utils/messages.ts:5235-5241`).
    #[test]
    fn a_kept_block_goes_back_on_the_next_turn() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("kept-block-next-turn");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let kept = r#"{"type":"compaction","z_new":null,"content":"earlier turns"}"#;
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let emitted = run_scripted_ask(CliConfig::default(), move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Read it.".to_string())
            } else {
                ApiReply::Blocks(vec![
                    serde_json::from_str(kept).unwrap(),
                    serde_json::json!({
                        "type": "mcp_tool_use", "id": "mcptoolu_1", "name": "q",
                        "server_name": "s", "input": {}
                    }),
                    serde_json::json!({
                        "type": "tool_use", "id": "toolu_kept", "name": "Read",
                        "input": {"file_path": "README.md"}
                    }),
                ])
            }
        });
        assert_eq!(
            emitted.last().unwrap()["result"],
            "Read it.",
            "{emitted:#?}"
        );

        let tool_round = requests.lock().unwrap().last().cloned().unwrap();
        let sent: Vec<_> = tool_round["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "assistant")
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .cloned()
            .collect();
        // Key order through the SDK's typed parse is W4's.
        assert_eq!(
            sent.iter()
                .filter(|block| block["type"] == "compaction")
                .cloned()
                .collect::<Vec<_>>(),
            [serde_json::from_str::<serde_json::Value>(kept).unwrap()],
            "{tool_round:#}"
        );
        assert!(
            sent.iter().all(|block| block["type"] != "mcp_tool_use"),
            "{tool_round:#}"
        );
        assert!(
            sent.iter().any(|block| block["id"] == "toolu_kept"),
            "{tool_round:#}"
        );
    }

    /// A Write the default mode asks about, for a file in the fixture's cwd.
    fn asking_write(fixture: &PrintResumeFixture, id: &str) -> serde_json::Value {
        serde_json::json!({
            "type": "tool_use",
            "id": id,
            "name": "Write",
            "input": {
                "file_path": fixture.original.join(format!("{id}.txt")).display().to_string(),
                "content": "x"
            }
        })
    }

    /// The `tool_result` blocks of the user messages in `emitted`.
    fn emitted_tool_results(emitted: &[serde_json::Value]) -> Vec<serde_json::Value> {
        emitted
            .iter()
            .filter(|message| message["type"] == "user")
            .filter_map(|message| message["message"]["content"].as_array())
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .cloned()
            .collect()
    }

    /// The scripted turns of a main thread that starts a general-purpose
    /// subagent whose first call is `sub_call`: the subagent ends after its
    /// tool result, the main thread after the Agent result.
    fn subagent_script(
        sub_call: serde_json::Value,
    ) -> impl Fn(&serde_json::Value) -> ApiReply + Send + Sync + 'static {
        move |request| {
            let text = request.to_string();
            if request["stream"] != true {
                ApiReply::Text("ok".to_string())
            } else if text.contains(r#""tool_use_id":"toolu_agent""#) {
                ApiReply::Text("Done.".to_string())
            } else if text.contains(r#""tool_use_id":"toolu_sub_write""#) {
                ApiReply::Text("sub done".to_string())
            } else if last_user_text(request) == "probe the file" {
                ApiReply::Blocks(vec![sub_call.clone()])
            } else {
                ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_agent",
                    "name": "Agent",
                    "input": {
                        "description": "probe",
                        "prompt": "probe the file",
                        "subagent_type": "general-purpose"
                    }
                })])
            }
        }
    }

    /// One ask on an engine whose `canUseTool` is `can_use_tool`, as print
    /// builds it for `--permission-prompt-tool stdio`.
    fn run_scripted_ask_with_resolver(
        can_use_tool: crate::tool::CanUseToolCallback,
        reply: impl Fn(&serde_json::Value) -> ApiReply + Send + Sync + 'static,
    ) -> Vec<serde_json::Value> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, reply);
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = emitted.clone();
        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: CliConfig::default(),
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(QueryEngine::output_sink(move |message| {
                sink.lock().unwrap().push(message);
            })),
            can_use_tool,
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        let outcome = runtime.block_on(engine.submit_message("Q".to_string(), None));
        server.abort();
        if let Err(error) = outcome {
            panic!("the ask threw: {error}");
        }
        emitted.lock().unwrap().clone()
    }

    /// A `canUseTool` shaped like `structuredIO.createCanUseTool` whose SDK
    /// denies every ask with `message`, recording what it was asked and under
    /// which agent id.
    fn denying_resolver(
        message: &'static str,
    ) -> (
        crate::tool::CanUseToolCallback,
        std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>,
    ) {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let can_use_tool = crate::tool::CanUseToolCallback::new_async_fallible(
            move |tool, input, context, assistant_message, tool_use_id, force_decision| {
                let seen = seen.clone();
                Box::pin(async move {
                    let result = crate::hooks::use_can_use_tool::has_permissions_or_forced(
                        tool,
                        input,
                        context,
                        assistant_message,
                        tool_use_id,
                        force_decision,
                    )
                    .await;
                    let crate::hooks::use_can_use_tool::CanUseToolResult::Ask(request) = result
                    else {
                        return result.into_decision();
                    };
                    seen.lock()
                        .unwrap()
                        .push((request.tool_use_id.clone(), context.agent_id.clone()));
                    Ok(crate::hooks::use_can_use_tool::decision_for_dialog_answer(
                        crate::types::permissions::PermissionPromptResponse::new(
                            crate::types::permissions::PermissionPromptChoice::Deny,
                        )
                        .with_decision_message(message),
                        &request,
                        input,
                        context,
                    ))
                })
            },
        );
        (can_use_tool, asked)
    }

    /// CC `print.ts:4276-4293`: with no `--permission-prompt-tool`,
    /// `canUseTool` is the bare `hasPermissionsToUseTool`, whose ask is the
    /// decision. `toolExecution.ts:995-1035` turns it into an error
    /// tool_result carrying the ask's message, the query goes on, and the
    /// engine records the denial (`QueryEngine.ts:261-268`).
    #[test]
    fn an_ask_without_a_prompt_tool_is_an_error_tool_result_and_a_denial_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("ask-without-prompt-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_write");
        let target = fixture.original.join("toolu_write.txt");

        let call = write.clone();
        let emitted = run_scripted_ask(CliConfig::default(), move |request| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![call.clone()])
            }
        });

        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["result"]),
            (&serde_json::json!("success"), &serde_json::json!("Done.")),
            "{emitted:#?}"
        );
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "Write",
                "tool_use_id": "toolu_write",
                "tool_input": write["input"],
            }]),
            "{result:#}"
        );
        let tool_results = emitted_tool_results(&emitted);
        assert_eq!(tool_results.len(), 1, "{emitted:#?}");
        assert_eq!(tool_results[0]["is_error"], true, "{tool_results:#?}");
        assert_eq!(
            tool_results[0]["content"],
            format!(
                "Claude requested permissions to write to {}, but you haven't granted it yet.",
                target.display()
            ),
            "{tool_results:#?}"
        );
        assert!(!target.exists());
    }

    /// CC `print.ts:5207-5220`: text input is a one-line stream that `read()`
    /// has finished by the first ask, so with `--permission-prompt-tool stdio`
    /// the ask fails as it is sent (`structuredIO.ts:480-482`). The `catch`
    /// turns it into a deny (`:639-649`) whose message is the error
    /// tool_result, the query goes on, and the engine records the denial.
    #[test]
    fn a_stdio_ask_after_text_input_fails_on_the_closed_stream_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("stdio-ask-after-text-input");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_write");
        let target = fixture.original.join("toolu_write.txt");
        let structured_io = SdkControlBridge::default();
        structured_io.close_input();

        let call = write.clone();
        let emitted = run_scripted_ask_with_resolver(
            get_can_use_tool_fn(Some("stdio"), &structured_io, on_permission_prompt()),
            move |request| {
                if request.to_string().contains("tool_result") {
                    ApiReply::Text("Done.".to_string())
                } else {
                    ApiReply::Blocks(vec![call.clone()])
                }
            },
        );

        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["result"]),
            (&serde_json::json!("success"), &serde_json::json!("Done.")),
            "{emitted:#?}"
        );
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "Write",
                "tool_use_id": "toolu_write",
                "tool_input": write["input"],
            }]),
            "{result:#}"
        );
        let tool_results = emitted_tool_results(&emitted);
        assert_eq!(tool_results.len(), 1, "{emitted:#?}");
        assert_eq!(tool_results[0]["is_error"], true, "{tool_results:#?}");
        assert_eq!(
            tool_results[0]["content"], "Tool permission request failed: Error: Stream closed",
            "{tool_results:#?}"
        );
        assert!(!target.exists());
    }

    /// CC `QueryEngine.ts:191`, `:369`, `:517`, `:1166-1168`: the engine
    /// hands its own read cache to the ask's context, so what the ask's Read
    /// put there is in the engine's cache when the ask ends, with nothing
    /// carried back.
    #[test]
    fn a_read_in_one_ask_lands_in_the_engines_read_cache_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("engine-read-cache");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let target = fixture.original.join("read-me.txt");
        std::fs::write(&target, "read in the first ask\n").unwrap();
        let read = serde_json::json!({
            "type": "tool_use",
            "id": "toolu_read",
            "name": "Read",
            "input": { "file_path": target.display().to_string() }
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![read.clone()])
            }
        });
        let (mut engine, emitted) = collecting_engine(CliConfig::default());
        let outcome = runtime.block_on(engine.submit_message("Q".to_string(), None));
        server.abort();
        outcome.unwrap();

        let tool_results = emitted_tool_results(&emitted.lock().unwrap());
        assert_eq!(tool_results.len(), 1, "{:#?}", emitted.lock().unwrap());
        assert_ne!(tool_results[0]["is_error"], true, "{tool_results:#?}");
        let cached = engine.get_read_file_state();
        assert!(
            cached
                .iter()
                .any(|entry| std::path::Path::new(&entry.path) == target.as_path()),
            "{cached:#?}"
        );
    }

    /// A team context led by this session (no agent id of its own,
    /// `teammate.ts:192-195`) with `alice` as its one teammate.
    fn led_team_context() -> crate::hooks::use_inbox_poller::InboxPollerTeamContext {
        let mut teammates = std::collections::BTreeMap::new();
        teammates.insert(
            "alice@alpha".to_string(),
            crate::hooks::use_inbox_poller::InboxPollerTeammateInfo {
                name: "alice".to_string(),
                ..Default::default()
            },
        );
        crate::hooks::use_inbox_poller::InboxPollerTeamContext {
            team_name: "alpha".to_string(),
            team_file_path: String::new(),
            lead_agent_id: "team-lead@alpha".to_string(),
            self_agent_id: None,
            self_agent_name: None,
            is_leader: None,
            self_agent_color: None,
            teammates,
        }
    }

    /// How many times the session has gone idle — the end of each `run()`.
    /// On the session's current-thread runtime, a test task that sees the
    /// count reach n runs only once the session yields after that idle, which
    /// for a team lead with active teammates is inside the inbox poll's wait.
    fn count_idle() -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        let idle = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        crate::utils::session_state::set_session_state_changed_listener(Some(std::sync::Arc::new(
            {
                let idle = idle.clone();
                move |state, _| {
                    if state == crate::utils::session_state::SessionState::Idle {
                        idle.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            },
        )));
        idle
    }

    async fn idle_reaches(idle: &std::sync::atomic::AtomicUsize, count: usize) {
        while idle.load(std::sync::atomic::Ordering::SeqCst) < count {
            tokio::task::yield_now().await;
        }
    }

    /// `alice`'s approval of a shutdown, in the team lead's inbox.
    fn alice_approves_shutdown() {
        crate::utils::teammate_mailbox::write_to_mailbox(
            "team-lead",
            crate::utils::teammate_mailbox::TeammateMessageInput {
                from: "alice".to_string(),
                text: crate::utils::teammate_mailbox::create_shutdown_approved_message(
                    "shutdown-1",
                    "alice",
                    None,
                    None,
                )
                .to_string(),
                timestamp: "2026-11-24T00:00:00.000Z".to_string(),
                color: Some("red".to_string()),
                summary: None,
            },
            Some("alpha"),
        )
        .unwrap();
    }

    /// CC `print.ts:2496-2614`: after its turn, a session leading a team with
    /// an active teammate reads its inbox; the unread message is marked read,
    /// a shutdown approval removes its teammate from the team file, frees its
    /// tasks and removes it from the team context, and the messages are asked
    /// as one prompt in `<teammate-message>` form. With no teammate left, the
    /// poll stops and the session ends.
    #[test]
    fn the_team_lead_asks_its_inbox_after_each_turn_like_official() {
        use crate::utils::message_queue_manager as queue;
        use crate::utils::swarm::team_helpers;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _team_lock = team_helpers::TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _task_lock = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("team-lead-inbox");
        // Team file and mailbox on disk; the mailbox write path also checks
        // the session write gate.
        let _team_io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::teammate_mailbox::clear_mailbox("team-lead", Some("alpha"));
        // The team file lists alice, who owns an unfinished task.
        let mut record = team_helpers::create_team_record(
            "alpha".to_string(),
            None,
            Some("team-lead".to_string()),
            None,
            "/tmp".to_string(),
        );
        record.members.push(team_helpers::TeamMemberRecord {
            agent_id: "alice@alpha".to_string(),
            name: "alice".to_string(),
            agent_type: None,
            model: None,
            prompt: None,
            color: None,
            plan_mode_required: None,
            joined_at_ms: 1,
            tmux_pane_id: "in-process".to_string(),
            cwd: "/tmp".to_string(),
            worktree_path: None,
            session_id: None,
            subscriptions: Vec::new(),
            backend_type: Some("in-process".to_string()),
            is_active: None,
            mode: None,
        });
        team_helpers::write_team_record_result(record).unwrap();
        let _ = crate::utils::tasks::reset_task_list("alpha");
        crate::utils::tasks::create_task(
            "alpha",
            crate::utils::tasks::NewTaskData {
                subject: "Review".to_string(),
                description: String::new(),
                active_form: None,
                status: "in_progress".to_string(),
                owner: Some("alice".to_string()),
                blocks: Vec::new(),
                blocked_by: Vec::new(),
                metadata: None,
            },
        )
        .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        store.replace_with(|state| {
            state.team_context = Some(std::sync::Arc::new(led_team_context()));
        });
        // A message with no color, then the approval.
        crate::utils::teammate_mailbox::write_to_mailbox(
            "team-lead",
            crate::utils::teammate_mailbox::TeammateMessageInput {
                from: "bob".to_string(),
                text: "findings attached".to_string(),
                timestamp: "2026-11-24T00:00:00.000Z".to_string(),
                color: None,
                summary: None,
            },
            Some("alpha"),
        )
        .unwrap();
        alice_approves_shutdown();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert_eq!(last_user_text(&requests[0]), "go");
        let inbox = crate::utils::teammate_mailbox::read_mailbox("team-lead", Some("alpha"));
        assert!(inbox.iter().all(|message| message.read));
        // `:2603-2609`: one block each, joined by a blank line; no color, no
        // attribute.
        assert_eq!(
            last_user_block(&requests[1]),
            format!(
                "<teammate-message teammate_id=\"bob\">\nfindings attached\n</teammate-message>\n\n\
                 <teammate-message teammate_id=\"alice\" color=\"red\">\n{}\n</teammate-message>",
                inbox[1].text
            )
        );
        assert!(
            store
                .get()
                .team_context
                .as_ref()
                .is_some_and(|team_context| team_context.teammates.is_empty())
        );
        // `:2562-2577`: out of the team file, its task back to pending with
        // no owner.
        assert!(
            team_helpers::read_team_file("alpha")
                .unwrap()
                .members
                .iter()
                .all(|member| member.name != "alice")
        );
        let task = crate::utils::tasks::get_task("alpha", "1").unwrap();
        assert_eq!((task.status.as_str(), task.owner), ("pending", None));
        assert_eq!(results(&written(&output)).len(), 2);
    }

    /// CC `print.ts:2617-2630`: with the input closed, an active teammate
    /// and nothing unread, the team lead is told to shut its team down —
    /// once: after the shutdown prompt's turn the poll finds nothing again
    /// and waits rather than telling it a second time. The teammate's
    /// approval, arriving during that wait, ends the poll.
    #[test]
    fn a_closed_input_tells_the_team_lead_to_shut_down_once_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("team-lead-shutdown");
        crate::utils::teammate_mailbox::clear_mailbox("team-lead", Some("alpha"));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        store.replace_with(|state| {
            state.team_context = Some(std::sync::Arc::new(led_team_context()));
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                // The shutdown prompt's turn is over and the poll waits.
                idle_reaches(&idle, 2).await;
                alice_approves_shutdown();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        let asked = asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 3, "{asked:#?}");
        assert_eq!(asked[0], "go");
        assert_eq!(asked[1], SHUTDOWN_TEAM_PROMPT);
        assert!(asked[2].starts_with("<teammate-message teammate_id=\"alice\""));
    }

    /// CC `print.ts:2632-2633`, `:4123`, `:4124-4139`: while the team lead
    /// polls, the stdin loop keeps taking input — a user line starts the
    /// next turn — and the input closing then ends the session at once, with
    /// no shutdown prompt (`run()` is not running).
    #[test]
    fn the_team_lead_poll_takes_input_and_ends_when_it_closes_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("team-lead-poll-input");
        crate::utils::teammate_mailbox::clear_mailbox("team-lead", Some("alpha"));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        store.replace_with(|state| {
            state.team_context = Some(std::sync::Arc::new(led_team_context()));
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                idle_reaches(&idle, 1).await;
                input
                    .send(sdk_user_line(serde_json::json!({"type": "user",
                        "message": {"role": "user", "content": "second"}})))
                    .await
                    .unwrap();
                idle_reaches(&idle, 2).await;
                input.close();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        assert_eq!(
            *asked.lock().unwrap(),
            ["go".to_string(), "second".to_string()]
        );
        assert!(!session.shutdown_prompt_injected);
    }

    /// CC `print.ts:2850-2862` with `:4124-4139`: an `end_session` while the
    /// team lead polls ends the stdin loop and, with no `run()` running, the
    /// session — no shutdown prompt, no further turn.
    #[test]
    fn end_session_during_the_team_lead_poll_ends_the_session_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("team-lead-poll-end-session");
        crate::utils::teammate_mailbox::clear_mailbox("team-lead", Some("alpha"));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        store.replace_with(|state| {
            state.team_context = Some(std::sync::Arc::new(led_team_context()));
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                idle_reaches(&idle, 1).await;
                input
                    .send(sdk_user_line(serde_json::json!({"type": "control_request",
                        "request_id": "end", "request": {"subtype": "end_session"}})))
                    .await
                    .unwrap();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        assert_eq!(*asked.lock().unwrap(), ["go".to_string()]);
        assert!(!session.shutdown_prompt_injected);
    }

    /// CC `print.ts:2639-2657`: the run tail waits for a working in-process
    /// teammate before it decides, and decides on the state after the wait —
    /// here the teammate ended during it, so nothing is left to shut down.
    #[test]
    fn the_run_tail_waits_for_working_teammates_before_it_decides_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("run-tail-waits");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        // Working: running and not idle.
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::InProcessTeammate(
                crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                    "teammate-1",
                    "bob",
                    "beta",
                ),
            ),
            &store,
        );
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                // The wait has registered its callback; the teammate ends.
                while !store.get().tasks.get("teammate-1").is_some_and(|task| {
                    crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                        .is_some_and(|task| !task.on_idle_callbacks.is_empty())
                }) {
                    tokio::task::yield_now().await;
                }
                assert!(
                    crate::tasks::in_process_teammate_task::kill_in_process_teammate(
                        "teammate-1",
                        &store,
                    )
                );
            })
        });
        server.abort();
        outcome.unwrap();

        assert_eq!(*asked.lock().unwrap(), ["go".to_string()]);
    }

    /// CC `print.ts:2637-2668`: when the input closed during a run, a
    /// session with an in-process teammate still running — leading no team —
    /// is told to shut it down before the session ends; once none runs, it
    /// ends.
    #[test]
    fn a_running_teammate_is_told_to_shut_down_when_the_input_closed_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("teammate-shutdown-on-close");
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        let mut teammate =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "teammate-1",
                "bob",
                "beta",
            );
        // Idle: nothing to wait for.
        teammate.is_idle = true;
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::InProcessTeammate(teammate),
            &store,
        );
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (seen, killer) = (asked.clone(), store.clone());
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            let text = last_user_block(request);
            if text == SHUTDOWN_TEAM_PROMPT {
                crate::tasks::in_process_teammate_task::kill_in_process_teammate(
                    "teammate-1",
                    &killer,
                );
            }
            seen.lock().unwrap().push(text);
            ApiReply::Text("Done.".to_string())
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(
            *asked.lock().unwrap(),
            ["go".to_string(), SHUTDOWN_TEAM_PROMPT.to_string()]
        );
    }

    /// Scheduled tasks on, with a session cron task due at the first check
    /// (every minute, created ten minutes ago), and the scheduler's ticks in
    /// the test's hands. The guards keep cron enabled for the test.
    fn due_cron_task(session: &mut HeadlessStreaming) -> (EnvVarGuard, async_channel::Sender<()>) {
        let guard = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_CRON");
        crate::utils::cron_tasks::reset_cron_tasks_for_test();
        crate::utils::cron_tasks::set_scheduled_tasks_enabled(true);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        crate::utils::cron_tasks::add_session_cron_task(crate::utils::cron_tasks::CronTask {
            id: "cron-1".to_string(),
            cron: "* * * * *".to_string(),
            prompt: "check the build".to_string(),
            created_at: now - 10 * 60_000,
            last_fired_at: None,
            recurring: true,
            permanent: false,
            durable: Some(false),
            agent_id: None,
        });
        // Capacity one: a send returns once the scheduler took the tick
        // before, which it handles before it waits again.
        let (ticks, rx) = async_channel::bounded(1);
        session.cron_ticks = Some(rx);
        (guard, ticks)
    }

    /// CC `print.ts:2709-2728`: a scheduled task due while the session waits
    /// for input fires: its prompt is queued and run at once — its own ask,
    /// tagged `cron` in the billing header.
    #[test]
    fn a_scheduled_task_runs_in_an_idle_session_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _attribution = EnvVarGuard::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let (_fixture, runtime) = session_fixture("cron-idle-fire");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let (_cron, ticks) = due_cron_task(&mut session);
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                idle_reaches(&idle, 1).await;
                ticks.send(()).await.unwrap();
                idle_reaches(&idle, 2).await;
                input.close();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert_eq!(last_user_block(&requests[0]), "go");
        assert!(!requests[0].to_string().contains("cc_workload="));
        assert_eq!(last_user_block(&requests[1]), "check the build");
        assert!(requests[1].to_string().contains(" cc_workload=cron;"));
    }

    /// CC `print.ts:2729` `isLoading: () => running || inputClosed`: a task
    /// due while `run()` runs does not fire then; the first tick after it
    /// ends fires it.
    #[test]
    fn a_scheduled_task_waits_while_a_turn_runs_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("cron-busy");
        let (release, released) = async_channel::bounded::<()>(1);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            let text = last_user_block(request);
            seen.lock().unwrap().push(text.clone());
            if text == "go" {
                ApiReply::AfterSignal(
                    released.clone(),
                    Box::new(ApiReply::Text("Done.".to_string())),
                )
            } else {
                ApiReply::Text("Done.".to_string())
            }
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let (_cron, ticks) = due_cron_task(&mut session);
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                // The turn has reached the API and waits there.
                while asked.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
                // The second send returns once the first tick was handled.
                ticks.send(()).await.unwrap();
                ticks.send(()).await.unwrap();
                assert!(
                    queue::peek(|command| command.agent_id.is_none()).is_none(),
                    "fired while the turn ran"
                );
                release.send(()).await.unwrap();
                idle_reaches(&idle, 1).await;
                // A tick after the turn fires the task (the second tick may
                // have been handled during the turn or after it).
                ticks.send(()).await.unwrap();
                idle_reaches(&idle, 2).await;
                input.close();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        assert_eq!(
            *asked.lock().unwrap(),
            ["go".to_string(), "check the build".to_string()]
        );
    }

    /// CC `print.ts:2711`, `:4124-4125`: once the input has closed nothing
    /// fires, and the scheduler stops.
    #[test]
    fn the_input_closing_stops_the_scheduler_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("cron-closed");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let (_cron, ticks) = due_cron_task(&mut session);
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let outcome = runtime.block_on(async {
            let (outcome, ()) = tokio::join!(session.read_input(), async {
                // The turn is over and the scheduler running; the task is
                // due at its next tick.
                idle_reaches(&idle, 1).await;
                input.close();
            });
            // A tick after the close fires nothing, and the scheduler lets go
            // of its ticks — it may have before this one.
            let _ = ticks.send(()).await;
            while !ticks.is_closed() {
                tokio::task::yield_now().await;
            }
            outcome
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        assert_eq!(*asked.lock().unwrap(), ["go".to_string()]);
        assert!(queue::peek(|command| command.agent_id.is_none()).is_none());
    }

    /// CC `print.ts:2712-2726`: what a fire queues.
    #[test]
    fn a_scheduled_task_queues_a_hidden_later_cron_prompt_like_official() {
        let command = scheduled_task_command("check the build");
        assert_eq!(command.value, "check the build");
        assert_eq!(command.mode, "prompt");
        assert!(command.uuid.as_deref().is_some_and(|uuid| !uuid.is_empty()));
        assert_eq!(
            command.priority,
            crate::utils::message_queue_manager::QueuePriority::Later
        );
        assert!(command.is_meta);
        assert_eq!(command.workload.as_deref(), Some("cron"));
        assert!(command.value_blocks.is_none() && command.agent_id.is_none());
        assert!(!command.skip_slash_commands);
    }

    /// CC `print.ts:2727`: `void run()` with nothing queued — the command a
    /// wake was for already taken — runs nothing: no turn, no
    /// running/idle.
    #[test]
    fn a_wake_with_nothing_queued_runs_nothing_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("cron-stale-wake");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let wake = session.cron_fires.0.clone();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, idle_after_wake) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                idle_reaches(&idle, 1).await;
                wake.try_send(()).unwrap();
                // The session has taken the wake.
                while !wake.is_empty() {
                    tokio::task::yield_now().await;
                }
                let idle_after_wake = idle.load(std::sync::atomic::Ordering::SeqCst);
                input.close();
                idle_after_wake
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        assert_eq!(idle_after_wake, 1);
        assert_eq!(*asked.lock().unwrap(), ["go".to_string()]);
    }

    /// CC `print.ts:2727` while the team lead polls (`running` is false
    /// there): a fire starts the next turn at once.
    #[test]
    fn a_scheduled_task_runs_while_the_team_lead_polls_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("cron-team-lead-poll");
        crate::utils::teammate_mailbox::clear_mailbox("team-lead", Some("alpha"));
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            let text = last_user_block(request);
            // The scheduled turn ends the team, so the poll ends after it.
            if text == "check the build" {
                alice_approves_shutdown();
            }
            seen.lock().unwrap().push(text);
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        store.replace_with(|state| {
            state.team_context = Some(std::sync::Arc::new(led_team_context()));
        });
        let (_cron, ticks) = due_cron_task(&mut session);
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let idle = count_idle();
        let (outcome, ()) = runtime.block_on(async {
            tokio::join!(session.read_input(), async {
                // The poll waits.
                idle_reaches(&idle, 1).await;
                ticks.send(()).await.unwrap();
                // The scheduled turn, then alice's approval.
                idle_reaches(&idle, 3).await;
                input.close();
            })
        });
        server.abort();
        crate::utils::session_state::set_session_state_changed_listener(None);
        outcome.unwrap();

        let asked = asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 3, "{asked:#?}");
        assert_eq!(
            asked[..2],
            ["go".to_string(), "check the build".to_string()]
        );
        assert!(asked[2].starts_with("<teammate-message teammate_id=\"alice\""));
    }

    /// CC `print.ts:1169-1192`, `:4875-4885`: a session interrupted on its
    /// prompt, resumed with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` set to any
    /// non-empty value, loses that prompt and the sentinel after it and
    /// queues the prompt again under a new uuid; unset or empty, nothing
    /// changes.
    #[test]
    fn an_interrupted_turn_is_queued_again_when_asked_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        let fixture = PrintResumeFixture::new("resume-interrupted-turn");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        // The transcript ends on the user's prompt.
        fixture.write_session(&id, &[]);
        let config = CliConfig {
            resume: Some(id.clone()),
            ..CliConfig::default()
        };
        let engine = |seed: Option<QueryEngineResumeSeed>| {
            QueryEngine::new(crate::query_engine::QueryEngineConfig {
                cli_config: config.clone(),
                schema: None,
                resume_seed: seed,
                mcp_state: Some(crate::state::app_state_store::McpState::default()),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: crate::query_engine::headless_commands_for_tests(),
            })
        };

        for (value, resumes) in [(None, false), (Some(""), false), (Some("0"), true)] {
            queue::reset_command_queue();
            let _resume = match value {
                Some(value) => EnvVarGuard::set("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", value),
                None => EnvVarGuard::unset("CLAUDE_CODE_RESUME_INTERRUPTED_TURN"),
            };
            let seed = load_headless_resume(&config, "text").unwrap().unwrap();
            let state = seed.turn_interruption_state().cloned();
            let Some(crate::utils::conversation::TurnInterruptionState::InterruptedPrompt {
                message,
            }) = &state
            else {
                panic!("{state:?}");
            };
            assert_eq!(message["uuid"], format!("{id}-user"));
            let mut engine = engine(Some(seed));
            // The prompt and the sentinel deserialization put after it.
            let before = engine
                .get_messages()
                .iter()
                .map(|message| message.uuid().to_string())
                .collect::<Vec<_>>();
            assert_eq!(before.len(), 2, "{before:?}");
            assert_eq!(before[0], format!("{id}-user"));

            resume_interrupted_turn(&mut engine, state);

            let queued = queue::get_command_queue();
            if resumes {
                assert!(engine.get_messages().is_empty(), "{value:?}");
                assert_eq!(queued.len(), 1, "{value:?}");
                assert_eq!(queued[0].mode, "prompt");
                assert_eq!(queued[0].value, "resume me");
                // `enqueue`'s default (`messageQueueManager.ts:128-130`).
                assert_eq!(
                    queued[0].priority,
                    crate::utils::message_queue_manager::QueuePriority::Next
                );
                assert!(
                    queued[0]
                        .uuid
                        .as_deref()
                        .is_some_and(|uuid| uuid != before[0])
                );
                assert!(!queued[0].is_meta);
            } else {
                assert_eq!(engine.get_messages().len(), 2, "{value:?}");
                assert!(queued.is_empty(), "{value:?}");
            }
        }

        let _resume = EnvVarGuard::set("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1");
        let resume = |id: &str| {
            queue::reset_command_queue();
            let config = CliConfig {
                resume: Some(id.to_string()),
                ..CliConfig::default()
            };
            let seed = load_headless_resume(&config, "text").unwrap().unwrap();
            let state = seed.turn_interruption_state().cloned();
            let mut engine = engine(Some(seed));
            resume_interrupted_turn(&mut engine, state);
            let left = engine
                .get_messages()
                .iter()
                .map(|message| message.uuid().to_string())
                .collect::<Vec<_>>();
            (left, queue::get_command_queue())
        };

        // Only the prompt and its sentinel go: what came before and the
        // system line after them stay, in order.
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[
                serde_json::json!({"type":"assistant","uuid":format!("{id}-assistant"),
                "parentUuid":format!("{id}-user"),"sessionId":id,"timestamp":"2026-10-29T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"text","text":"Sure."}]}}),
                serde_json::json!({"type":"user","uuid":format!("{id}-second"),
                "parentUuid":format!("{id}-assistant"),"sessionId":id,
                "timestamp":"2026-10-29T01:00:02Z","message":{"role":"user","content":"second"}}),
                serde_json::json!({"type":"system","subtype":"local_command",
                "uuid":format!("{id}-system"),"parentUuid":format!("{id}-second"),
                "sessionId":id,"timestamp":"2026-10-29T01:00:03Z","level":"info",
                "content":"<local-command-stdout>ok</local-command-stdout>"}),
            ],
        );
        let (left, queued) = resume(&id);
        assert_eq!(
            left,
            [
                format!("{id}-user"),
                format!("{id}-assistant"),
                format!("{id}-system")
            ]
        );
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].value, "second");

        // Interrupted mid-turn: the continuation message is queued, its
        // content a text block (`conversationRecovery.ts:209-214`), with no
        // isMeta of its own (`print.ts:1187-1191` sets none).
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[
                serde_json::json!({"type":"assistant","uuid":format!("{id}-assistant"),
                "parentUuid":format!("{id}-user"),"sessionId":id,"timestamp":"2026-10-29T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","id":"read-1",
                    "name":"Read","input":{"file_path":"/x"}}]}}),
                serde_json::json!({"type":"user","uuid":format!("{id}-result"),
                "parentUuid":format!("{id}-assistant"),"sessionId":id,
                "timestamp":"2026-10-29T01:00:02Z","message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"read-1","content":"x"}]}}),
            ],
        );
        let (left, queued) = resume(&id);
        assert_eq!(
            left,
            [
                format!("{id}-user"),
                format!("{id}-assistant"),
                format!("{id}-result")
            ]
        );
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].value, "Continue from where you left off.");
        assert_eq!(
            queued[0].value_blocks,
            Some(vec![serde_json::json!({
                "type": "text",
                "text": "Continue from where you left off."
            })])
        );
        assert!(!queued[0].is_meta);
        queue::reset_command_queue();
    }

    /// CC `print.ts:1169-1192` through `run()`: `-p --resume` of a session
    /// interrupted on its prompt, with the variable set, asks that prompt
    /// again merged with the new one (`joinPromptValues`, `:428-434`), with
    /// neither the old prompt nor its sentinel left in the history.
    #[test]
    fn a_resumed_print_session_asks_the_interrupted_prompt_again_like_official() {
        use crate::utils::message_queue_manager as queue;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _resume = EnvVarGuard::set("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1");
        let fixture = PrintResumeFixture::new("resume-interrupted-run");
        std::env::set_current_dir(&fixture.original).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(&id, &[]);
        let server_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&server_runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let code = run(&CliConfig {
            print: true,
            prompt: Some("and then this".to_string()),
            resume: Some(id),
            ..CliConfig::default()
        });
        server.abort();
        queue::reset_command_queue();
        assert_eq!(code, 0);
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert_eq!(last_user_text(&requests[0]), "resume me\nand then this");
        // Besides the user context prepended ahead of the conversation, the
        // request holds the merged prompt only: no assistant (the sentinel)
        // and no message that is the old prompt alone.
        let messages = requests[0]["messages"].as_array().unwrap();
        let text = |message: &serde_json::Value| match &message["content"] {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        assert!(
            messages
                .iter()
                .all(|message| message["role"] == "user" && text(message) != "resume me"),
            "{messages:#?}"
        );
    }

    /// CC `print.ts:2911-2916`: only an initialize starts `run()` for what
    /// is queued — another control request does not — and one refused as
    /// "Already initialized" still does (`handleInitializeRequest` returns
    /// at `:4355-4366`, it does not throw); with nothing queued it does not.
    #[test]
    fn only_an_initialize_starts_the_queued_commands_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("initialize-starts-run");
        let (mut session, _input, _output) = headless_session(CliConfig::default());
        let control = |subtype: &str| {
            sdk_user_line(serde_json::json!({"type": "control_request",
                "request_id": subtype, "request": {"subtype": subtype}}))
        };
        queue::enqueue(queue::QueuedCommand::new("resume me", "prompt"));
        runtime.block_on(async {
            assert!(!session.handle_input(control("mcp_status")).await);
            assert!(session.handle_input(control("initialize")).await);
            assert!(session.input.initialized);
            assert!(session.handle_input(control("initialize")).await);
            queue::reset_command_queue();
            assert!(!session.handle_input(control("initialize")).await);
        });
    }

    /// CC `print.ts:2911-2916`: a command queued before initialize — an
    /// interrupted turn resumed — runs once initialize has set the session
    /// up, with no user line needed.
    #[test]
    fn initialize_runs_a_command_queued_before_it_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("initialize-runs-queued");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        queue::enqueue(queue::QueuedCommand::new("resume me", "prompt"));
        let (mut session, input, output) = headless_session(CliConfig::default());
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "control_request",
                "request_id": "init", "request": {"subtype": "initialize"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert_eq!(last_user_text(&requests[0]), "resume me");
        assert_eq!(results(&written(&output)).len(), 1);
    }

    /// CC `print.ts:1147-1155`: the read cache starts from what the loaded
    /// transcript read, and the cache persists across asks.
    #[test]
    fn a_resumed_engine_starts_from_the_transcripts_reads_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("engine-resume-read-cache");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let target = fixture.original.join("resumed.rs");
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[
                serde_json::json!({"type":"assistant","uuid":format!("{id}-assistant"),
                "parentUuid":format!("{id}-user"),"sessionId":id,"timestamp":"2026-10-29T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","id":"read-1",
                    "name":"Read","input":{"file_path":target.display().to_string()}}]}}),
                serde_json::json!({"type":"user","uuid":format!("{id}-result"),
                "parentUuid":format!("{id}-assistant"),"sessionId":id,
                "timestamp":"2026-10-29T01:00:02Z","message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"read-1","content":"     1→fn resumed() {}"}]}}),
            ],
        );
        let config = CliConfig {
            resume: Some(id.clone()),
            ..CliConfig::default()
        };
        let resume_seed = load_headless_resume(&config, "text").unwrap();
        assert!(resume_seed.is_some());

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) =
            spawn_scripted_messages_api(&runtime, |_| ApiReply::Text("Done.".to_string()));
        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: config,
            schema: None,
            resume_seed,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        let read_back = |engine: &QueryEngine| {
            engine
                .get_read_file_state()
                .into_iter()
                .find(|entry| std::path::Path::new(&entry.path) == target.as_path())
                .and_then(|entry| entry.content)
        };
        // Seeded before any ask, as print seeds it at startup.
        assert_eq!(read_back(&engine).as_deref(), Some("fn resumed() {}"));
        runtime
            .block_on(engine.submit_message("first".to_string(), None))
            .unwrap();
        assert_eq!(read_back(&engine).as_deref(), Some("fn resumed() {}"));
        // A later ask keeps the same cache.
        runtime
            .block_on(engine.submit_message("second".to_string(), None))
            .unwrap();
        server.abort();
        assert_eq!(read_back(&engine).as_deref(), Some("fn resumed() {}"));
    }

    /// CC `toolHooks.ts:356-365`: a PreToolUse allow without `updatedInput`
    /// for a tool that needs the user (AskUserQuestion) goes back through
    /// `canUseTool`. With no prompt tool that is the bare
    /// `hasPermissionsToUseTool`, which asks: the ask's message becomes the
    /// error tool_result, the query goes on, and the ask is a denial.
    #[test]
    fn a_hook_allow_for_an_interactive_tool_still_asks_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("hook-allow-interactive-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let allow =
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#;
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "PreToolUse": [{
                        "matcher": "AskUserQuestion",
                        "hooks": [{"type": "command", "command": format!("printf '%s' '{allow}'")}],
                    }],
                })),
                ..Default::default()
            },
            None,
            false,
        );
        let input = serde_json::json!({
            "questions": [{
                "question": "Proceed?",
                "header": "Proceed",
                "options": [
                    {"label": "Yes", "description": "Continue"},
                    {"label": "No", "description": "Stop"}
                ],
                "multiSelect": false
            }]
        });

        let call = serde_json::json!({
            "type": "tool_use", "id": "toolu_ask", "name": "AskUserQuestion", "input": input
        });
        let emitted = run_scripted_ask(CliConfig::default(), move |request| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![call.clone()])
            }
        });

        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["result"]),
            (&serde_json::json!("success"), &serde_json::json!("Done.")),
            "{emitted:#?}"
        );
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "AskUserQuestion",
                "tool_use_id": "toolu_ask",
                "tool_input": input,
            }]),
            "{result:#}"
        );
        let tool_results = emitted_tool_results(&emitted);
        assert_eq!(
            (&tool_results[0]["is_error"], &tool_results[0]["content"]),
            (
                &serde_json::json!(true),
                &serde_json::json!("Answer questions?")
            ),
            "{tool_results:#?}"
        );
    }

    /// A subagent runs on its parent's `canUseTool` (`runAgent.ts:753`), so
    /// its ask ends the same way and lands in the ask's `permission_denials`.
    #[test]
    fn a_subagent_ask_without_a_prompt_tool_is_a_denial_of_the_ask_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("subagent-ask-without-prompt-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_sub_write");

        let emitted = run_scripted_ask(CliConfig::default(), subagent_script(write.clone()));

        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["result"]),
            (&serde_json::json!("success"), &serde_json::json!("Done.")),
            "{emitted:#?}"
        );
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "Write",
                "tool_use_id": "toolu_sub_write",
                "tool_input": write["input"],
            }]),
            "{result:#}"
        );
        assert!(!fixture.original.join("toolu_sub_write.txt").exists());
    }

    /// With `--permission-prompt-tool stdio` the main thread's ask goes to
    /// the SDK, and a deny is recorded exactly once, by the engine's wrapper
    /// around the `canUseTool` that answered it.
    #[test]
    fn a_main_thread_ask_denied_through_the_prompt_tool_is_recorded_once() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("main-ask-prompt-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_write");

        let (resolver, asked) = denying_resolver("no from the SDK");

        let call = write.clone();
        let emitted = run_scripted_ask_with_resolver(resolver, move |request| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![call.clone()])
            }
        });

        assert_eq!(*asked.lock().unwrap(), [("toolu_write".to_string(), None)]);
        let result = emitted.last().unwrap();
        assert_eq!(result["subtype"], "success", "{emitted:#?}");
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "Write",
                "tool_use_id": "toolu_write",
                "tool_input": write["input"],
            }]),
            "{result:#}"
        );
        let tool_results = emitted_tool_results(&emitted);
        assert_eq!(
            (&tool_results[0]["is_error"], &tool_results[0]["content"]),
            (
                &serde_json::json!(true),
                &serde_json::json!("no from the SDK")
            ),
            "{tool_results:#?}"
        );
    }

    /// CC `runAgent.ts:753`: a subagent runs on its parent's `canUseTool`,
    /// which with `--permission-prompt-tool stdio` is
    /// `structuredIO.createCanUseTool`. Its ask reaches the SDK under its own
    /// `agent_id` (`structuredIO.ts:601`), and the deny is recorded once.
    #[test]
    fn a_subagent_ask_goes_to_the_prompt_tool_under_its_agent_id_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("subagent-ask-prompt-tool");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_sub_write");
        let (resolver, asked) = denying_resolver("no from the SDK");

        let emitted = run_scripted_ask_with_resolver(resolver, subagent_script(write.clone()));

        let asked = asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].0, "toolu_sub_write");
        assert!(
            asked[0].1.as_deref().is_some_and(|id| !id.is_empty()),
            "the subagent asks under its own agent id: {asked:?}"
        );
        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["result"]),
            (&serde_json::json!("success"), &serde_json::json!("Done.")),
            "{emitted:#?}"
        );
        assert_eq!(
            result["permission_denials"],
            serde_json::json!([{
                "tool_name": "Write",
                "tool_use_id": "toolu_sub_write",
                "tool_input": write["input"],
            }]),
            "{result:#}"
        );
    }

    /// One ask against the scripted API on a fresh engine for `config`; what
    /// it yielded.
    fn run_scripted_ask(
        config: CliConfig,
        reply: impl Fn(&serde_json::Value) -> ApiReply + Send + Sync + 'static,
    ) -> Vec<serde_json::Value> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, reply);
        let (mut engine, emitted) = collecting_engine(config);
        let outcome = runtime.block_on(engine.submit_message("Q".to_string(), None));
        server.abort();
        if let Err(error) = outcome {
            panic!("the ask threw: {error}");
        }
        emitted.lock().unwrap().clone()
    }

    /// One replayed ask of the SDK message content `content` under `sdk_id`
    /// against `reply`; what it yielded.
    fn run_replayed_ask(
        config: CliConfig,
        sdk_id: &str,
        content: serde_json::Value,
        reply: impl Fn(&serde_json::Value) -> ApiReply + Send + Sync + 'static,
    ) -> Vec<serde_json::Value> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, reply);
        let (mut engine, emitted) = collecting_engine(config);
        let outcome = runtime.block_on(engine.submit_message(
            crate::utils::process_user_input::PromptValue::from_json(content),
            Some(crate::query_engine::QueryEngineReplayInput {
                uuid: Some(sdk_id.to_string()),
                is_meta: false,
            }),
        ));
        server.abort();
        outcome.expect("the turn");
        emitted.lock().unwrap().clone()
    }

    fn replay_config() -> CliConfig {
        CliConfig {
            replay_user_messages: true,
            include_partial_messages: true,
            ..CliConfig::default()
        }
    }

    /// CC's oracle with `--replay-user-messages --include-partial-messages`
    /// (Node and Bun): the acknowledgment comes once — not again for the
    /// tool result and the answer after it — after the stream's first events
    /// and before the first assistant, once that assistant is recorded
    /// (`QueryEngine.ts:739-750`); it echoes the prompt's content as sent
    /// under a fresh `{role, content}`.
    #[test]
    fn the_replay_ack_follows_the_first_recorded_message_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("replay-ack");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let sdk_id = uuid::Uuid::new_v4().to_string();
        let content = serde_json::json!([{"type": "text", "text": "please SCEN_TEXT"}]);
        let emitted = run_replayed_ask(replay_config(), &sdk_id, content.clone(), |request| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![
                    serde_json::json!({"type": "text", "text": "Reading."}),
                    serde_json::json!({
                        "type": "tool_use",
                        "id": "toolu_read_1",
                        "name": "Read",
                        "input": {"file_path": "README.md"}
                    }),
                ])
            }
        });

        assert!(
            emitted
                .iter()
                .filter(|value| value["type"] == "assistant")
                .count()
                >= 2,
            "a turn of several recorded messages: {emitted:#?}"
        );
        let acks = emitted
            .iter()
            .enumerate()
            .filter(|(_, value)| value["isReplay"] == true)
            .collect::<Vec<_>>();
        assert_eq!(acks.len(), 1, "{emitted:#?}");
        let (ack_at, ack) = acks[0];
        assert_eq!(ack["uuid"], serde_json::json!(sdk_id));
        assert_eq!(
            ack["message"],
            serde_json::json!({"role": "user", "content": content})
        );
        let message_start = emitted
            .iter()
            .position(|value| value["event"]["type"] == "message_start")
            .expect("partial messages are on");
        let first_assistant = emitted
            .iter()
            .position(|value| value["type"] == "assistant")
            .expect("the reply");
        assert!(
            message_start < ack_at && ack_at + 1 == first_assistant,
            "{emitted:#?}"
        );
    }

    /// CC's oracle for a prompt command (Node and Bun): the submitted uuid
    /// went to the command's loading metadata
    /// (`processSlashCommand.tsx:1235-1238`), so that is what the
    /// acknowledgment echoes — not the `/init` the SDK sent. A block input
    /// whose last block is the command's text is the same command
    /// (`inputString`, `processUserInput.ts:337-344`).
    #[test]
    fn a_prompt_commands_ack_echoes_its_loading_metadata_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("replay-ack-command");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        for content in [
            serde_json::json!("/init"),
            serde_json::json!([
                {"type": "document", "source": {"type": "url", "url": "https://e.invalid/a.pdf"}},
                {"type": "text", "text": "/init"},
            ]),
        ] {
            let sdk_id = uuid::Uuid::new_v4().to_string();
            let emitted = run_replayed_ask(replay_config(), &sdk_id, content.clone(), |_| {
                ApiReply::Text("Done.".to_string())
            });
            let ack = emitted
                .iter()
                .find(|value| value["isReplay"] == true)
                .unwrap_or_else(|| panic!("an ack for {content}: {emitted:#?}"));
            assert_eq!(ack["uuid"], serde_json::json!(sdk_id));
            assert_eq!(
                ack["message"]["content"],
                "<command-message>init</command-message>\n<command-name>/init</command-name>",
                "{content}"
            );
        }
    }

    /// CC `processSlashCommand.tsx:472-490`: a slash input that names no
    /// command but a path-like `/a.b` is a prompt, its message
    /// `prepareUserContent({inputString, precedingInputBlocks})` under the
    /// submitted id — what the acknowledgment echoes (`QueryEngine.ts:735-
    /// 750`): the blocks before the text, then the text.
    #[test]
    fn a_path_like_slash_prompts_ack_carries_its_preceding_blocks_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("replay-ack-path-like");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let sdk_id = uuid::Uuid::new_v4().to_string();
        let content = serde_json::json!([
            {"type": "document", "source": {"type": "url", "url": "https://e.invalid/a.pdf"}},
            {"type": "text", "text": "/a.b explain"},
        ]);
        let emitted = run_replayed_ask(replay_config(), &sdk_id, content.clone(), |_| {
            ApiReply::Text("Done.".to_string())
        });
        let ack = emitted
            .iter()
            .find(|value| value["isReplay"] == true)
            .unwrap_or_else(|| panic!("an ack: {emitted:#?}"));
        assert_eq!(ack["uuid"], serde_json::json!(sdk_id));
        assert_eq!(ack["message"]["content"], content);
    }

    /// An API error first: the synthetic error assistant is the first
    /// recorded message, so the acknowledgment comes right before it (CC's
    /// oracle: ack, assistant, result); with replay off there is none.
    #[test]
    fn the_replay_ack_precedes_a_first_api_error_and_needs_replay_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("replay-ack-error");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let sdk_id = uuid::Uuid::new_v4().to_string();
        let emitted =
            run_replayed_ask(replay_config(), &sdk_id, serde_json::json!("hello"), |_| {
                ApiReply::Status(400)
            });
        let ack_at = emitted
            .iter()
            .position(|value| value["isReplay"] == true)
            .unwrap_or_else(|| panic!("an ack: {emitted:#?}"));
        assert_eq!(emitted[ack_at + 1]["type"], "assistant", "{emitted:#?}");
        assert_eq!(emitted[ack_at]["message"]["content"], "hello");

        let quiet = run_replayed_ask(
            CliConfig::default(),
            &sdk_id,
            serde_json::json!("hello"),
            |_| ApiReply::Text("Done.".to_string()),
        );
        assert!(
            !quiet.iter().any(|value| value["isReplay"] == true),
            "{quiet:#?}"
        );
    }

    /// CC `query.ts:1412-1479`, `:1054-1059` and `QueryEngine.ts:959-968`:
    /// with `CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES`, a tool batch starts a
    /// summary request whose label goes out once the next response has
    /// streamed — `{type, summary, preceding_tool_use_ids, session_id, uuid}`
    /// — before the result, and only then.
    #[test]
    fn a_tool_batch_yields_its_summary_after_the_next_response_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("tool-use-summary");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // A Read inside the working directory needs no permission; each
        // ask's `setCwd` takes the process's cwd, which the fixture restores.
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();
        let reply = |request: &serde_json::Value| {
            let request = request.to_string();
            if request.contains("Write a short summary label") {
                ApiReply::Text("Read README".to_string())
            } else if request.contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_read_1",
                    "name": "Read",
                    "input": {"file_path": "README.md"}
                })])
            }
        };

        let quiet = run_scripted_ask(CliConfig::default(), reply);
        assert!(
            !quiet
                .iter()
                .any(|value| value["type"] == "tool_use_summary"),
            "the gate is off: {quiet:#?}"
        );

        let _gate = EnvVarGuard::set("CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES", "1");
        let emitted = run_scripted_ask(CliConfig::default(), reply);
        let summaries = emitted
            .iter()
            .enumerate()
            .filter(|(_, value)| value["type"] == "tool_use_summary")
            .collect::<Vec<_>>();
        assert_eq!(summaries.len(), 1, "{emitted:#?}");
        let (at, summary) = summaries[0];
        assert_eq!(
            keys(summary),
            [
                "type",
                "summary",
                "preceding_tool_use_ids",
                "session_id",
                "uuid"
            ]
        );
        assert_eq!(summary["summary"], "Read README");
        assert_eq!(
            summary["preceding_tool_use_ids"],
            serde_json::json!(["toolu_read_1"])
        );
        let last_assistant = emitted
            .iter()
            .rposition(|value| value["type"] == "assistant")
            .unwrap();
        assert_eq!(
            emitted[last_assistant]["message"]["content"][0]["text"],
            "Done."
        );
        assert!(last_assistant < at, "{emitted:#?}");
        assert_eq!(emitted[at + 1]["type"], "result", "{emitted:#?}");
    }

    /// CC's oracle (Node and Bun) with the summary gate on and a follow-up
    /// that answers 400: an API error is a yielded message, not a throw
    /// (`claude.ts:2738-2804`), so the loop still reaches the pending summary
    /// (`query.ts:1054-1059`) — the error assistant, then the summary, then
    /// the result.
    #[test]
    fn a_pending_summary_still_follows_an_api_error_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("tool-use-summary-api-error");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _gate = EnvVarGuard::set("CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES", "1");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();

        let emitted = run_scripted_ask(CliConfig::default(), |request| {
            let request = request.to_string();
            if request.contains("Write a short summary label") {
                ApiReply::Text("Read README".to_string())
            } else if request.contains("tool_result") {
                ApiReply::Status(400)
            } else {
                ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_read_1",
                    "name": "Read",
                    "input": {"file_path": "README.md"}
                })])
            }
        });
        let summary = emitted
            .iter()
            .position(|value| value["type"] == "tool_use_summary")
            .unwrap_or_else(|| panic!("the pending summary: {emitted:#?}"));
        let error = emitted
            .iter()
            .rposition(|value| value["type"] == "assistant")
            .unwrap();
        assert!(
            emitted[error]["message"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("API Error: 400")),
            "{emitted:#?}"
        );
        assert_eq!(summary, error + 1, "{emitted:#?}");
        assert_eq!(emitted[summary + 1]["type"], "result", "{emitted:#?}");
    }

    /// CC `QueryEngine.ts:874-890`: with replay on, a command the query
    /// drained mid-turn as a `queued_command` attachment goes out as the
    /// user message it queued, under the command's own uuid; with replay off
    /// it does not.
    #[test]
    fn a_queued_command_replays_as_its_user_message_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        let fixture = PrintResumeFixture::new("queued-command-replay");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();
        let notification = "<task-notification>\n<task-id>t1</task-id>\n</task-notification>";
        let enqueue = || {
            let mut command = queue::QueuedCommand::new(notification, "task-notification");
            command.uuid = Some("queued-command-uuid".to_string());
            queue::reset_command_queue();
            queue::enqueue(command);
        };
        let reply = |request: &serde_json::Value| {
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_read_1",
                    "name": "Read",
                    "input": {"file_path": "README.md"}
                })])
            }
        };
        let sdk_id = uuid::Uuid::new_v4().to_string();

        enqueue();
        let emitted = run_replayed_ask(
            replay_config(),
            &sdk_id,
            serde_json::json!("please SCEN_TEXT"),
            reply,
        );
        let replays = emitted
            .iter()
            .filter(|value| value["isReplay"] == true && value["uuid"] == "queued-command-uuid")
            .collect::<Vec<_>>();
        assert_eq!(replays.len(), 1, "{emitted:#?}");
        assert_eq!(
            keys(replays[0]),
            [
                "type",
                "message",
                "session_id",
                "parent_tool_use_id",
                "uuid",
                "timestamp",
                "isReplay",
            ]
        );
        assert_eq!(
            replays[0]["message"],
            serde_json::json!({"role": "user", "content": notification})
        );
        assert_eq!(replays[0]["parent_tool_use_id"], serde_json::Value::Null);

        enqueue();
        let quiet = run_replayed_ask(
            CliConfig::default(),
            &sdk_id,
            serde_json::json!("please SCEN_TEXT"),
            reply,
        );
        // The query did drain it into its attachment, replay or not.
        let left = queue::get_command_queue_length();
        queue::reset_command_queue();
        assert_eq!(left, 0, "{quiet:#?}");
        assert!(
            !quiet
                .iter()
                .any(|value| value["uuid"] == "queued-command-uuid"),
            "{quiet:#?}"
        );
    }

    /// A print session (CC `runHeadlessStreaming`) reading `input`, with an
    /// engine like [`collecting_engine`]'s. The output is json, so nothing
    /// reaches stdout, and keeps every message written.
    fn headless_session(
        config: CliConfig,
    ) -> (
        HeadlessStreaming,
        async_channel::Sender<Result<StructuredInput, String>>,
        SharedHeadlessOutput,
    ) {
        let output: SharedHeadlessOutput =
            std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("json", false)));
        let turn_result = TurnResult::default();
        let replay_user_messages = config.replay_user_messages;
        let workload = config.workload.clone();
        let engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: config,
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: Some(headless_engine_sink(output.clone(), turn_result.clone())),
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model: None,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        let (input, rx) = async_channel::unbounded();
        let session = HeadlessStreaming::new(
            engine,
            output.clone(),
            SdkControlBridge::default(),
            crate::tool::HandleElicitationCallback::default(),
            turn_result,
            SharedSuggestionState::default(),
            rx,
            replay_user_messages,
            workload,
        );
        (session, input, output)
    }

    /// An SDK user line as the stdin reader parses it.
    fn sdk_user_line(value: serde_json::Value) -> Result<StructuredInput, String> {
        parse_stream_json_line(&value.to_string(), 1).map_err(String::from)
    }

    fn written(output: &SharedHeadlessOutput) -> Vec<serde_json::Value> {
        output.lock().unwrap().written.clone()
    }

    fn results(written: &[serde_json::Value]) -> Vec<&serde_json::Value> {
        written
            .iter()
            .filter(|value| value["type"] == "result")
            .collect()
    }

    /// CC `print.ts:428-434`.
    #[test]
    fn join_prompt_values_joins_strings_and_otherwise_blocks_like_official() {
        use crate::utils::message_queue_manager::QueuedCommand;
        let text = |value: &str| QueuedCommand::new(value, "prompt");
        let blocks = |value: &str, blocks: serde_json::Value| QueuedCommand {
            value_blocks: Some(blocks.as_array().unwrap().clone()),
            ..QueuedCommand::new(value, "prompt")
        };
        let one = blocks("a", serde_json::json!([{"type": "text", "text": "a"}]));
        assert_eq!(
            join_prompt_values(std::slice::from_ref(&one)),
            ("a".to_string(), one.value_blocks.clone())
        );
        assert_eq!(
            join_prompt_values(&[text("a"), text("b")]),
            ("a\nb".to_string(), None)
        );
        assert_eq!(
            join_prompt_values(&[
                text("a"),
                blocks(
                    "b\nc",
                    serde_json::json!([{"type": "text", "text": "b"}, {"type": "text", "text": "c"}])
                ),
            ]),
            (
                "a\nb\nc".to_string(),
                Some(vec![
                    serde_json::json!({"type": "text", "text": "a"}),
                    serde_json::json!({"type": "text", "text": "b"}),
                    serde_json::json!({"type": "text", "text": "c"}),
                ])
            )
        );
    }

    /// CC `print.ts:443-455`: a prompt with the head's workload and meta flag.
    #[test]
    fn only_a_prompt_with_the_heads_meta_flag_batches_like_official() {
        use crate::utils::message_queue_manager::QueuedCommand;
        let head = QueuedCommand::new("a", "prompt");
        assert!(can_batch_with(
            &head,
            Some(&QueuedCommand::new("b", "prompt"))
        ));
        assert!(!can_batch_with(&head, None));
        assert!(!can_batch_with(
            &head,
            Some(&QueuedCommand::new("b", "task-notification"))
        ));
        let meta = QueuedCommand {
            is_meta: true,
            ..QueuedCommand::new("b", "prompt")
        };
        assert!(!can_batch_with(&head, Some(&meta)));
        assert!(can_batch_with(&meta, Some(&meta)));
        let cron = QueuedCommand {
            workload: Some(crate::utils::workload_context::WORKLOAD_CRON.to_string()),
            ..QueuedCommand::new("b", "prompt")
        };
        assert!(!can_batch_with(&head, Some(&cron)));
        assert!(!can_batch_with(&cron, Some(&head)));
        assert!(can_batch_with(&cron, Some(&cron)));
    }

    /// CC `print.ts:2015-2092`: only a notification with a `<status>` is an
    /// event; its fields come from the tags, in CC's key order.
    #[test]
    fn a_task_notification_event_reads_its_tags_like_official() {
        let event = task_notification_event(
            "<task-notification>\n<task-id>bg-1</task-id>\n<tool-use-id>toolu_9</tool-use-id>\n<output-file>/tmp/out</output-file>\n<status>killed</status>\n<summary>Agent stopped</summary>\n<usage><total_tokens>120</total_tokens><tool_uses>3</tool_uses><duration_ms>4500</duration_ms></usage>\n</task-notification>",
        )
        .unwrap();
        assert_eq!(
            keys(&event),
            [
                "type",
                "subtype",
                "task_id",
                "tool_use_id",
                "status",
                "output_file",
                "summary",
                "usage",
                "session_id",
                "uuid",
            ]
        );
        assert_eq!(event["subtype"], "task_notification");
        assert_eq!(event["task_id"], "bg-1");
        assert_eq!(event["tool_use_id"], "toolu_9");
        // `killed` is reported as `stopped`.
        assert_eq!(event["status"], "stopped");
        assert_eq!(event["output_file"], "/tmp/out");
        assert_eq!(event["summary"], "Agent stopped");
        assert_eq!(
            event["usage"],
            serde_json::json!({"total_tokens": 120, "tool_uses": 3, "duration_ms": 4500})
        );

        // A status outside the four is `completed`; no tool use id, no
        // usage without both counts, a missing duration is 0.
        let event = task_notification_event(
            "<task-id>bg-2</task-id><status>weird</status><usage><total_tokens>5</total_tokens></usage>",
        )
        .unwrap();
        assert_eq!(event["status"], "completed");
        assert_eq!(event["output_file"], "");
        assert!(event.get("tool_use_id").is_none(), "{event}");
        assert!(event.get("usage").is_none(), "{event}");
        let event = task_notification_event(
            "<status>completed</status><usage><total_tokens>5</total_tokens><tool_uses>1</tool_uses></usage>",
        )
        .unwrap();
        assert_eq!(event["usage"]["duration_ms"], 0);

        // A progress ping carries no status.
        assert_eq!(
            task_notification_event("<task-id>bg-3</task-id><summary>working</summary>"),
            None
        );
    }

    /// CC `print.ts:3011-3016`: `cancel_async_message` takes the queued
    /// commands under the uuid out of the queue; without one it takes the
    /// commands without one (`undefined === undefined`).
    #[test]
    fn cancel_async_message_takes_the_queued_command_out_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut engine, _) = collecting_engine(CliConfig::default());
        let mut initialized = true;
        let cancel = |request: serde_json::Value| ControlInput {
            request_id: "cancel-1".to_string(),
            request,
        };
        queue::enqueue(queue::QueuedCommand {
            uuid: Some("u1".to_string()),
            ..queue::QueuedCommand::new("first", "prompt")
        });
        queue::enqueue(queue::QueuedCommand {
            uuid: Some("u2".to_string()),
            ..queue::QueuedCommand::new("second", "prompt")
        });
        queue::enqueue(queue::QueuedCommand::new(
            "<task-notification/>",
            "task-notification",
        ));

        runtime.block_on(handle_control_request_for_test(
            cancel(serde_json::json!({"subtype": "cancel_async_message", "message_uuid": "u1"})),
            &mut initialized,
            &mut engine,
            &SdkControlBridge::default(),
        ));
        let values = |queue: Vec<queue::QueuedCommand>| {
            queue
                .into_iter()
                .map(|command| command.value)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            values(queue::get_command_queue()),
            ["second", "<task-notification/>"]
        );

        // A uuid that is not a string equals no command's (`5 === "u2"`,
        // `null === undefined` are false).
        for message_uuid in [serde_json::json!(5), serde_json::Value::Null] {
            runtime.block_on(handle_control_request_for_test(
                cancel(serde_json::json!({
                    "subtype": "cancel_async_message",
                    "message_uuid": message_uuid,
                })),
                &mut initialized,
                &mut engine,
                &SdkControlBridge::default(),
            ));
        }
        assert_eq!(queue::get_command_queue_length(), 2);

        runtime.block_on(handle_control_request_for_test(
            cancel(serde_json::json!({"subtype": "cancel_async_message"})),
            &mut initialized,
            &mut engine,
            &SdkControlBridge::default(),
        ));
        let left = values(queue::get_command_queue());
        queue::reset_command_queue();
        assert_eq!(left, ["second"]);
    }

    /// CC `print.ts:4042-4110`: a host that ran a tool itself sends its
    /// result on a user line, which is a prompt like any other — a turn runs
    /// with the result after the assistant's call, and the host gets its
    /// result message. Read as history instead, nothing ran and the host
    /// waited for a result that never came.
    #[test]
    fn a_tool_result_line_runs_a_turn_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("tool-result-line");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Got it.".to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig::default());
        let call = serde_json::json!({"type": "tool_use", "id": "toolu_host",
            "name": "Read", "input": {"file_path": "README.md"}});
        let result = serde_json::json!({"type": "tool_result", "tool_use_id": "toolu_host",
            "content": "manifest"});
        input
            .try_send(
                parse_stream_json_line(
                    &serde_json::json!({"type": "assistant", "uuid": "assistant-host",
                    "message": {"id": "msg_host", "role": "assistant", "model": "claude-test",
                        "content": [call.clone()], "stop_reason": "tool_use",
                        "usage": {"input_tokens": 1, "output_tokens": 1,
                            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}})
                    .to_string(),
                    1,
                )
                .map_err(String::from),
            )
            .unwrap();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": [result.clone()]}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        let messages = requests[0]["messages"].as_array().unwrap();
        let called = messages
            .iter()
            .position(|message| message["role"] == "assistant" && message["content"][0] == call)
            .unwrap_or_else(|| panic!("{:#}", requests[0]));
        let sent = last_user_blocks(&requests[0]);
        assert_eq!(
            (
                &sent[0]["type"],
                &sent[0]["tool_use_id"],
                &sent[0]["content"]
            ),
            (&result["type"], &result["tool_use_id"], &result["content"]),
            "{:#}",
            requests[0]
        );
        assert_eq!(called + 1, messages.len() - 1, "{:#}", requests[0]);
        let written = written(&output);
        assert_eq!(results(&written).len(), 1, "{written:#?}");
        assert_eq!(results(&written)[0]["result"], "Got it.", "{written:#?}");
    }

    /// CC `print.ts:1946-1982`: prompts queued before `run()` dequeues go to
    /// the model as one prompt, joined by newlines under the last uuid. With
    /// replay on, print acknowledges the others itself, before the ask, and
    /// the engine acknowledges the merged one.
    #[test]
    fn prompts_queued_together_run_as_one_ask_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("batched-prompts");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(replay_config());
        let first = "11111111-1111-4111-8111-111111111111";
        let second = "22222222-2222-4222-8222-222222222222";
        input
            .try_send(sdk_user_line(
                serde_json::json!({"type": "user", "uuid": first,
                "message": {"role": "user", "content": "first"}}),
            ))
            .unwrap();
        input
            .try_send(sdk_user_line(
                serde_json::json!({"type": "user", "uuid": second,
                "message": {"role": "user", "content": [{"type": "text", "text": "second"}]}}),
            ))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        // One value was blocks, so the prompt is two text blocks.
        assert!(
            holds_run(
                &last_user_blocks(&requests[0]),
                &[
                    serde_json::json!({"type": "text", "text": "first"}),
                    serde_json::json!({"type": "text", "text": "second"}),
                ]
            ),
            "{requests:#?}"
        );
        let written = written(&output);
        let acks = written
            .iter()
            .filter(|value| value["isReplay"] == true)
            .collect::<Vec<_>>();
        assert_eq!(acks.len(), 2, "{written:#?}");
        // Print's own, for the one the merge left behind: its value as sent.
        assert_eq!(acks[0]["uuid"], first);
        assert_eq!(
            acks[0]["message"],
            serde_json::json!({"role": "user", "content": "first"})
        );
        assert_eq!(
            keys(acks[0]),
            [
                "type",
                "message",
                "session_id",
                "parent_tool_use_id",
                "uuid",
                "isReplay"
            ]
        );
        // The engine's, for the merged prompt: one value was blocks, so all
        // are.
        assert_eq!(acks[1]["uuid"], second);
        assert_eq!(
            acks[1]["message"]["content"],
            serde_json::json!([
                {"type": "text", "text": "first"},
                {"type": "text", "text": "second"},
            ])
        );
        assert_eq!(results(&written).len(), 1, "{written:#?}");
    }

    /// CC `print.ts:4102-4109` → `:2148-2154` → `QueryEngine.ts:416-428` →
    /// `processTextPrompt.ts:89-94`: an SDK user line's blocks — an image, a
    /// URL document, the text — are the prompt as sent: the request's user
    /// message carries them, and the acknowledgment echoes them.
    #[test]
    fn an_sdk_prompt_of_blocks_is_asked_as_sent_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("sdk-block-prompt");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(replay_config());
        let sdk_id = "33333333-3333-4333-8333-333333333333";
        let content = serde_json::json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                "data": crate::utils::image_resizer::png_base64(2, 2)}},
            {"type": "document", "source": {"type": "url", "url": "https://e.invalid/a.pdf"}},
            {"type": "text", "text": "describe them"},
        ]);
        input
            .try_send(sdk_user_line(
                serde_json::json!({"type": "user", "uuid": sdk_id,
                "message": {"role": "user", "content": content}}),
            ))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert!(
            holds_run(&last_user_blocks(&requests[0]), content.as_array().unwrap()),
            "{requests:#?}"
        );
        let written = written(&output);
        let ack = written
            .iter()
            .find(|value| value["isReplay"] == true && value["uuid"] == sdk_id)
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert_eq!(
            ack["message"],
            serde_json::json!({"role": "user", "content": content})
        );
        assert_eq!(results(&written).len(), 1, "{written:#?}");
    }

    /// An SDK prompt's text blocks keep their other keys (`processTextPrompt.ts:89-94`):
    /// the first request, whose breakpoint is the prompt, replaces the last
    /// block's `cache_control` on its copy and keeps the first block's
    /// (`claude.ts:611-618`); the next, whose breakpoint has moved on, sends
    /// both blocks as they were sent (`:621-630`), the user's own marker with
    /// them.
    #[test]
    fn an_sdk_prompt_s_text_block_keys_reach_each_request_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("sdk-block-keys");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("tool_result") {
                ApiReply::Text("Done.".to_string())
            } else {
                ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use", "id": "toolu_keys", "name": "Read",
                    "input": {"file_path": "README.md"}
                })])
            }
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let first = r#"{"type":"text","text":"first","cache_control":{"type":"ephemeral","ttl":"5m"},"citations":null}"#;
        let last = r#"{"type":"text","text":"read it","cache_control":{"type":"ephemeral","ttl":"5m"},"z":1}"#;
        let content: Vec<serde_json::Value> = [first, last]
            .iter()
            .map(|block| serde_json::from_str(block).unwrap())
            .collect();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": content}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        let prompt_blocks = |request: &serde_json::Value| -> Vec<String> {
            request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|message| message["role"] == "user")
                .filter_map(|message| message["content"].as_array())
                .flatten()
                .filter(|block| block["text"] == "first" || block["text"] == "read it")
                .map(|block| serde_json::to_string(block).unwrap())
                .collect()
        };
        let sent = prompt_blocks(&requests[0]);
        assert_eq!(sent.len(), 2, "{:#}", requests[0]);
        assert_eq!(sent[0], first);
        let marked: serde_json::Value = serde_json::from_str(&sent[1]).unwrap();
        assert_eq!(
            marked.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["type", "text", "cache_control", "z"]
        );
        assert_ne!(marked["cache_control"], content[1]["cache_control"]);
        assert_eq!(
            prompt_blocks(&requests[1]),
            [first, last],
            "{:#}",
            requests[1]
        );
    }

    /// A user line the reader counts is one print's loop takes: a line with
    /// a top-level `content` of an image alone has no `message` and no text,
    /// and is asked, leaving no count behind — a count left over would make
    /// an `interrupt` between turns abort the next ask
    /// (`QueryEngineControl::interrupt`).
    #[test]
    fn a_counted_block_line_without_a_message_is_taken() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("counted-block-line");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let image = serde_json::json!({"type": "image", "source": {"type": "base64",
            "media_type": "image/png", "data": crate::utils::image_resizer::png_base64(2, 2)}});
        let line = serde_json::json!({"type": "user", "content": [image]});
        let taken = process_line(Ok(line.to_string()), 1, &SdkControlBridge::default(), false)
            .expect("the line reaches the stdin loop");
        assert!(take_on_arrival(
            &taken,
            &session.engine_control,
            &session.suggestion
        ));
        assert_eq!(session.engine_control.queued_users_for_test(), 1);
        input.try_send(taken).unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(session.engine_control.queued_users_for_test(), 0);
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert!(
            holds_run(&last_user_blocks(&requests[0]), &[image]),
            "{requests:#?}"
        );
    }

    /// CC `processUserInput.ts:316-336`: a resize that fails throws out of
    /// the ask, before any request.
    #[test]
    fn a_failed_resize_fails_the_ask_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("failed-resize");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let outcome = runtime.block_on(engine.submit_message(
            crate::utils::process_user_input::PromptValue::Blocks(vec![
                serde_json::json!({"type": "image"}),
                serde_json::json!({"type": "text", "text": "what is this"}),
            ]),
            None,
        ));
        server.abort();
        assert_eq!(
            outcome,
            Err("Cannot read properties of undefined (reading 'type')".to_string())
        );
        assert!(requests.lock().unwrap().is_empty());
    }

    /// CC `processUserInput.ts:316-336`, `:577-605`: an image past the
    /// limits is resized before the prompt is made of it, a meta message
    /// after the prompt gives its sizes, and the acknowledgment is of the
    /// prompt as made — the resized image (`QueryEngine.ts:739-748` echoes
    /// `msgToAck.message`) — and of it only.
    #[test]
    fn an_sdk_image_past_the_limits_is_resized_with_its_metadata_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("sdk-image-resize");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut engine, emitted) = collecting_engine(replay_config());
        let sdk_id = uuid::Uuid::new_v4().to_string();
        let sent_image = crate::utils::image_resizer::png_base64(2500, 500);
        let content = serde_json::json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": sent_image}},
            {"type": "text", "text": "what is this"},
        ]);
        let outcome = runtime.block_on(engine.submit_message(
            crate::utils::process_user_input::PromptValue::from_json(content),
            Some(crate::query_engine::QueryEngineReplayInput {
                uuid: Some(sdk_id.clone()),
                is_meta: false,
            }),
        ));
        server.abort();
        outcome.expect("the turn");

        let metadata = "[Image: original 2500x500, displayed at 2000x400. Multiply coordinates by 1.25 to map to original image.]";
        let decoded_size = |block: &serde_json::Value| {
            use base64::Engine as _;
            use image::GenericImageView as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(block["source"]["data"].as_str().unwrap())
                .unwrap();
            image::load_from_memory(&bytes).unwrap().dimensions()
        };
        // The request: the resized image, the text, then the sizes.
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        let blocks = last_user_blocks(&requests[0]);
        let image = blocks
            .iter()
            .position(|block| block["type"] == "image")
            .unwrap_or_else(|| panic!("{blocks:#?}"));
        assert_eq!(decoded_size(&blocks[image]), (2000, 400));
        // The meta message is merged into the prompt's, a newline at the
        // text seam (`joinTextAtSeam`, `messages.ts:2505-2515`).
        assert_eq!(blocks[image + 1]["text"], "what is this\n");
        assert!(
            blocks[image + 2]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with(metadata)),
            "{blocks:#?}"
        );
        // The history: the prompt under the SDK's id, then the meta message.
        let history = engine.get_messages();
        let prompt = history
            .iter()
            .position(|message| message.uuid() == sdk_id)
            .unwrap_or_else(|| panic!("{history:#?}"));
        assert!(
            matches!(
                &history[prompt + 1],
                Message::User(user) if matches!(
                    user.content.as_slice(),
                    [crate::types::message::UserContent::MetaText(text)] if text == metadata
                )
            ),
            "{history:#?}"
        );
        // One acknowledgment, of the prompt with the resized image.
        let emitted = emitted.lock().unwrap().clone();
        let acks = emitted
            .iter()
            .filter(|value| value["isReplay"] == true)
            .collect::<Vec<_>>();
        assert_eq!(acks.len(), 1, "{emitted:#?}");
        assert_eq!(acks[0]["uuid"], sdk_id.as_str());
        let acked = acks[0]["message"]["content"].as_array().unwrap();
        assert_eq!(acked.len(), 2);
        assert_ne!(acked[0]["source"]["data"], sent_image.as_str());
        assert_eq!(decoded_size(&acked[0]), (2000, 400));
        assert_eq!(
            acked[1],
            serde_json::json!({"type": "text", "text": "what is this"})
        );
    }

    /// CC `print.ts:1169-1192`: an interrupted prompt with an image is
    /// queued as it was recorded, blocks included, and asked again with
    /// them, merged with the new prompt (`joinPromptValues`: one value is
    /// blocks, so the new prompt becomes a text block after them).
    #[test]
    fn a_resumed_interrupted_prompt_keeps_its_blocks_like_official() {
        use crate::utils::message_queue_manager as queue;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _resume = EnvVarGuard::set("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1");
        let fixture = PrintResumeFixture::new("resume-interrupted-blocks");
        std::env::set_current_dir(&fixture.original).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let path = fixture.write_session(&id, &[]);
        let image = serde_json::json!({"type": "image", "source": {"type": "base64",
            "media_type": "image/png", "data": crate::utils::image_resizer::png_base64(2, 2)}});
        let prompt = serde_json::json!([{"type": "text", "text": "resume me"}, image]);
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({"type": "user", "uuid": format!("{id}-user"),
                    "parentUuid": null, "sessionId": id, "cwd": fixture.original,
                    "timestamp": "2026-10-29T01:00:00Z",
                    "message": {"role": "user", "content": prompt}})
            ),
        )
        .unwrap();
        let server_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&server_runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let code = run(&CliConfig {
            print: true,
            prompt: Some("and then this".to_string()),
            resume: Some(id),
            ..CliConfig::default()
        });
        server.abort();
        queue::reset_command_queue();
        assert_eq!(code, 0);
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert!(
            holds_run(
                &last_user_blocks(&requests[0]),
                &[
                    serde_json::json!({"type": "text", "text": "resume me"}),
                    image,
                    serde_json::json!({"type": "text", "text": "and then this"}),
                ]
            ),
            "{requests:#?}"
        );
    }

    /// CC `print.ts:2010-2094`: a task notification queued by a background
    /// task runs as its own turn after the prompt's: the SDK hears of it as
    /// `system/task_notification`, then the model sees it as the prompt.
    #[test]
    fn a_queued_task_notification_runs_as_its_own_turn_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("notification-turn");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text(
                if request.to_string().contains("bg-1") {
                    "Noted."
                } else {
                    "Hi."
                }
                .to_string(),
            )
        });
        // As `enqueueAgentNotification` queues it (`LocalAgentTask.tsx:345`).
        crate::tasks::local_agent_task::enqueue_agent_notification_xml(
            "<task-notification>\n<task-id>bg-1</task-id>\n<status>completed</status>\n<summary>Agent done</summary>\n</task-notification>"
                .to_string(),
        );
        let (mut session, input, output) = headless_session(CliConfig::default());
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(requests.lock().unwrap().len(), 2);
        let written = written(&output);
        let turns = written
            .iter()
            .filter(|value| {
                value["type"] == "result"
                    || (value["type"] == "system" && value["subtype"] == "task_notification")
            })
            .map(|value| {
                value["result"]
                    .as_str()
                    .map_or_else(|| value["task_id"].to_string(), str::to_string)
            })
            .collect::<Vec<_>>();
        assert_eq!(turns, ["Hi.", "\"bg-1\"", "Noted."], "{written:#?}");
        assert_eq!(queue::get_command_queue_length(), 0);
        // CC queues it without `isMeta` (`LocalAgentTask.tsx:345`), so it is
        // asked as a visible user message (`print.ts:2154`).
        let notification = session
            .engine
            .get_messages()
            .iter()
            .find_map(|message| match message {
                Message::User(user)
                    if user.content.iter().any(|block| {
                        matches!(
                            block,
                            crate::types::message::UserContent::Text(text)
                                | crate::types::message::UserContent::MetaText(text)
                                if text.contains("bg-1")
                        )
                    }) =>
                {
                    Some(user.clone())
                }
                _ => None,
            })
            .expect("the notification's user message");
        assert!(
            notification
                .content
                .iter()
                .all(|block| matches!(block, crate::types::message::UserContent::Text(_))),
            "{notification:#?}"
        );
    }

    /// CC `print.ts:2152-2154` → `QueryEngine.ts:426`: a command queued with
    /// `isMeta` — a scheduled task's fire — is asked as a meta user message,
    /// which the ask does not acknowledge (`:466-474`), while the user's
    /// prompt is acknowledged.
    #[test]
    fn a_meta_command_is_asked_as_a_meta_user_message_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("meta-command");
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(last_user_block(request));
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig {
            replay_user_messages: true,
            ..CliConfig::default()
        });
        queue::enqueue(scheduled_task_command("check the build"));
        let meta_uuid = queue::peek(|_| true)
            .and_then(|command| command.uuid)
            .unwrap();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "uuid": "user-1", "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(
            *asked.lock().unwrap(),
            ["go".to_string(), "check the build".to_string()]
        );
        let meta = session
            .engine
            .get_messages()
            .iter()
            .find_map(|message| match message {
                Message::User(user) if user.uuid == meta_uuid => Some(user.clone()),
                _ => None,
            })
            .expect("the meta prompt's user message");
        assert!(
            meta.content
                .iter()
                .all(|block| matches!(block, crate::types::message::UserContent::MetaText(_))),
            "{meta:#?}"
        );
        let acknowledged = written(&output)
            .into_iter()
            .filter(|value| value["type"] == "user" && value["isReplay"] == true)
            .map(|value| value["uuid"].clone())
            .collect::<Vec<_>>();
        assert_eq!(acknowledged, [serde_json::json!("user-1")]);
    }

    /// CC `query.ts:1566-1578` through print's loop: a user message that
    /// arrives while a turn runs is queued at once, so the turn's next
    /// attachment pass takes it — replayed as the user message it queued —
    /// and it never becomes an ask of its own (oracle `out-queue-node`).
    #[test]
    fn a_user_message_sent_mid_turn_joins_the_turn_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("mid-turn-message");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, input, output) = headless_session(replay_config());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let mid_turn = input.clone();
        let second = "22222222-2222-4222-8222-222222222222";
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("tool_result") {
                return ApiReply::Text("Done.".to_string());
            }
            // Sent while the turn waits for the model; the reply waits until
            // print's loop has queued it.
            let _ = mid_turn.try_send(sdk_user_line(serde_json::json!({"type": "user",
                "uuid": second, "message": {"role": "user", "content": "second message"}})));
            mid_turn.close();
            ApiReply::AfterQueued(
                "second message".to_string(),
                Box::new(ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_read_1",
                    "name": "Read",
                    "input": {"file_path": "README.md"}
                })])),
            )
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "please read"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert!(
            requests[1].to_string().contains("second message"),
            "{:#}",
            requests[1]
        );
        let written = written(&output);
        let replays = written
            .iter()
            .filter(|value| value["isReplay"] == true && value["uuid"] == second)
            .collect::<Vec<_>>();
        assert_eq!(replays.len(), 1, "{written:#?}");
        assert_eq!(replays[0]["message"]["content"], "second message");
        assert_eq!(results(&written).len(), 1, "{written:#?}");
        assert_eq!(queue::get_command_queue_length(), 0);
    }

    /// CC `print.ts:3011-3016` while a turn runs: a `cancel_async_message`
    /// sent after a user message, both while the turn waits for the model,
    /// takes that message out of the queue as it is read and answers
    /// `cancelled: true` — so the turn's attachment pass (`query.ts:1566-1578`)
    /// never sees it, and the answer is out before the turn asks the model
    /// again.
    #[test]
    fn a_cancel_sent_mid_turn_takes_its_message_out_before_the_turn_can() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("mid-turn-cancel");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, input, output) = headless_session(replay_config());
        // Control responses go to stdout.
        let lines = capture_stdout_lines_for_test();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let answered = std::sync::Arc::new(std::sync::Mutex::new(None));
        let answer = answered.clone();
        let mid_turn = input.clone();
        let second = "22222222-2222-4222-8222-222222222222";
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("tool_result") {
                // What print wrote before the turn asked the model again.
                while let Ok(line) = lines.try_recv() {
                    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
                    if value["response"]["request_id"] == "cancel-second" {
                        *answer.lock().unwrap() = Some(value);
                    }
                }
                return ApiReply::Text("Done.".to_string());
            }
            // Both sent while the turn waits for the model; the reply waits
            // until print's loop has taken them.
            let _ = mid_turn.try_send(sdk_user_line(serde_json::json!({"type": "user",
                "uuid": second, "message": {"role": "user", "content": "second message"}})));
            let _ = mid_turn.try_send(sdk_user_line(serde_json::json!({
                "type": "control_request", "request_id": "cancel-second",
                "request": {"subtype": "cancel_async_message", "message_uuid": second}})));
            mid_turn.close();
            ApiReply::AfterInputTaken(
                mid_turn.clone(),
                Box::new(ApiReply::Blocks(vec![serde_json::json!({
                    "type": "tool_use",
                    "id": "toolu_read_1",
                    "name": "Read",
                    "input": {"file_path": "README.md"}
                })])),
            )
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "please read"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert!(
            !requests[1].to_string().contains("second message"),
            "{:#}",
            requests[1]
        );
        let answer = answered
            .lock()
            .unwrap()
            .clone()
            .expect("the cancel answered before the turn's next request");
        assert_eq!(
            answer["response"]["response"],
            serde_json::json!({"cancelled": true})
        );
        let written = written(&output);
        assert_eq!(results(&written).len(), 1, "{written:#?}");
        assert!(
            !written
                .iter()
                .any(|value| value["isReplay"] == true && value["uuid"] == second),
            "{written:#?}"
        );
        assert_eq!(queue::get_command_queue_length(), 0);
    }

    /// CC `print.ts:1858-1863`: a `'now'` message aborts the turn in
    /// progress with the reason `interrupt`, which leaves no interruption
    /// message behind (`query.ts`), and runs next.
    #[test]
    fn a_now_message_interrupts_the_turn_and_runs_next_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("now-message");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, input, output) = headless_session(CliConfig::default());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let urgent = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("right now") {
                return ApiReply::Text("Done.".to_string());
            }
            let urgent = urgent.clone();
            ApiReply::StallInTextBlock(
                "Working".to_string(),
                std::sync::Arc::new(move || {
                    let _ = urgent.try_send(sdk_user_line(serde_json::json!({"type": "user",
                        "priority": "now",
                        "message": {"role": "user", "content": "right now"}})));
                    urgent.close();
                }),
            )
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "slow task"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert_eq!(last_user_text(&requests[1]), "right now");
        assert!(
            !requests[1]
                .to_string()
                .contains(crate::utils::messages::INTERRUPT_MESSAGE),
            "{:#}",
            requests[1]
        );
        let written = written(&output);
        assert_eq!(results(&written).len(), 2, "{written:#?}");
        assert_eq!(results(&written)[1]["result"], "Done.");
    }

    /// CC `print.ts:2216-2236`, `:2408-2423`: the result of a turn that
    /// leaves a background agent running is held back; once the agent stops
    /// — here by a `stop_task` the SDK sent during the turn, which waited
    /// for the turn to end — the held result goes out.
    #[test]
    fn a_result_is_held_back_while_a_background_agent_runs_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("held-back-result");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        // How much had been written when the agent stopped.
        let stopped_at = std::sync::Arc::new(std::sync::Mutex::new(None));
        let _unsubscribe = store.subscribe({
            let (store, output, stopped_at) = (store.clone(), output.clone(), stopped_at.clone());
            std::sync::Arc::new(move || {
                let stopped = store
                    .get()
                    .tasks
                    .get("bg-1")
                    .is_some_and(|task| task.status() == "killed");
                let mut stopped_at = stopped_at.lock().unwrap();
                if stopped && stopped_at.is_none() {
                    *stopped_at = Some(output.lock().unwrap().written.len());
                }
            })
        });
        let stop = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |_| {
            let _ = stop.try_send(Ok(StructuredInput::Control(
                ControlInput {
                    request_id: "stop-1".to_string(),
                    request: serde_json::json!({"subtype": "stop_task", "task_id": "bg-1"}),
                },
                None,
            )));
            stop.close();
            ApiReply::Text("Done.".to_string())
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "start an agent"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        let stopped_at = stopped_at.lock().unwrap().expect("the agent was stopped");
        assert!(
            result >= stopped_at,
            "the result went out before the agent stopped: {written:#?}"
        );
        assert_eq!(results(&written).len(), 1, "{written:#?}");
    }

    /// CC `print.ts:2368-2406`: with the input already closed, `run()` still
    /// waits for a background shell to finish before the session ends — the
    /// result itself goes out at once, only agents hold it — and a running
    /// teammate is not waited for (gh-30008).
    #[test]
    fn the_session_waits_for_background_tasks_but_not_teammates_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let fixture = PrintResumeFixture::new("background-wait");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) =
            spawn_scripted_messages_api(&runtime, |_| ApiReply::Text("Done.".to_string()));
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalShell(
                crate::tasks::local_shell_task::guards::LocalShellTaskState {
                    id: "shell-1".to_string(),
                    task_type: "local_bash".to_string(),
                    status: "running".to_string(),
                    description: "server".to_string(),
                    command: "npm run dev".to_string(),
                    result: None,
                    notified: false,
                    shell_command: None,
                    unregister_cleanup: None,
                    last_reported_total_lines: 0,
                    is_backgrounded: true,
                    agent_id: None,
                    tool_use_id: None,
                    kind: None,
                    start_time_ms: 0,
                    end_time_ms: None,
                },
            ),
            &store,
        );
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::Other(crate::tasks::types::TaskStateOther {
                id: "mate-1".to_string(),
                task_type: "in_process_teammate".to_string(),
                status: "running".to_string(),
                description: "teammate".to_string(),
                is_backgrounded: Some(true),
                notified: false,
            }),
            &store,
        );
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let ended = std::cell::Cell::new(false);
        let outcome = runtime.block_on(async {
            let session_run = async {
                let outcome = session.read_input().await;
                ended.set(true);
                outcome
            };
            let shell_exit = async {
                // The session's own progress, which has no event to wait on.
                while !written(&output)
                    .iter()
                    .any(|value| value["type"] == "result")
                {
                    tokio::task::yield_now().await;
                }
                // Nothing is awaited between the result and the end of a
                // session that does not wait, so it would have ended here.
                assert!(!ended.get(), "the session ended with the shell running");
                crate::utils::task::framework::update_task_state("shell-1", &store, |task| {
                    match task.as_ref() {
                        crate::tasks::types::TaskState::LocalShell(shell) => {
                            std::sync::Arc::new(crate::tasks::types::TaskState::LocalShell(
                                crate::tasks::local_shell_task::guards::LocalShellTaskState {
                                    status: "completed".to_string(),
                                    ..shell.clone()
                                },
                            ))
                        }
                        _ => std::sync::Arc::clone(task),
                    }
                });
            };
            let (outcome, ()) = tokio::join!(session_run, shell_exit);
            outcome
        });
        server.abort();
        outcome.unwrap();
        assert!(ended.get());
        assert_eq!(results(&written(&output)).len(), 1);
    }

    /// A test session's common setup: the locks, an empty queue, a fixture
    /// project as the cwd, and a current-thread runtime.
    fn session_fixture(name: &str) -> (PrintResumeFixture, tokio::runtime::Runtime) {
        let fixture = PrintResumeFixture::new(name);
        std::env::set_current_dir(&fixture.original).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        (fixture, runtime)
    }

    /// A line the port could not read, arriving while a turn runs, waits for
    /// the turn: its error result is a `result`, and one inside the turn
    /// would end it early for an SDK reading results as turn ends. CC has no
    /// such line (`structuredIO.ts:457-462` exits).
    #[test]
    fn a_line_print_cannot_read_mid_turn_is_reported_after_the_turn() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("unreadable-mid-turn");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let bad = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |_| {
            let _ = bad.try_send(Err("stream-json line 2 has invalid content".to_string()));
            bad.close();
            // Answered once print's loop has taken the line.
            ApiReply::AfterInputTaken(bad.clone(), Box::new(ApiReply::Text("Done.".to_string())))
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let turn = written
            .iter()
            .position(|value| value["type"] == "result" && value["result"] == "Done.")
            .unwrap_or_else(|| panic!("{written:#?}"));
        let error = written
            .iter()
            .position(|value| value["subtype"] == "error_during_execution")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(turn < error, "{written:#?}");
    }

    /// CC `print.ts:5207-5225`: text input is a one-line stream of a user
    /// message without a uuid, which ends after it; a prompt of only
    /// whitespace is no line at all.
    #[test]
    fn text_input_is_a_one_line_stream_that_ends_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("text-input-stream");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });

        let blank = text_input_stream(" \n\t".to_string());
        assert!(blank.is_closed() && blank.is_empty());

        let input = text_input_stream("hello".to_string());
        assert!(input.is_closed(), "nothing else can be sent on it");
        let line = runtime.block_on(input.recv()).unwrap();
        assert!(
            matches!(&line, Ok(StructuredInput::User(user)) if user.uuid.is_none()
                && user.message == serde_json::json!({"role": "user", "content": "hello"})),
            "{line:?}"
        );

        let (mut session, _input, output) = headless_session(CliConfig::default());
        session.input.rx = text_input_stream("hello".to_string());
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert_eq!(results(&written(&output)).len(), 1);
    }

    /// `cometix -p` end to end: the launch builds the session over the text
    /// stream, one ask runs, and the process is done with exit code 0.
    #[test]
    fn print_text_mode_asks_once_and_ends() {
        use crate::utils::message_queue_manager as queue;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let fixture = PrintResumeFixture::new("text-mode-end-to-end");
        std::env::set_current_dir(&fixture.original).unwrap();
        // The launch drives its own runtime; the API answers from another.
        let server_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&server_runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let code = run(&CliConfig {
            print: true,
            prompt: Some("hello from text mode".to_string()),
            ..CliConfig::default()
        });
        server.abort();
        assert_eq!(code, 0);
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert_eq!(last_user_text(&requests[0]), "hello from text mode");
    }

    /// `cometix -p --workload cron` end to end (`main.tsx:3963`,
    /// `print.ts:2146`): the launch hands `--workload` to the session, and
    /// the ask's request carries it in the billing header.
    #[test]
    fn print_hands_its_workload_to_the_ask_like_official() {
        use crate::utils::message_queue_manager as queue;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _attribution = EnvVarGuard::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let fixture = PrintResumeFixture::new("text-mode-workload");
        std::env::set_current_dir(&fixture.original).unwrap();
        let server_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&server_runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let code = run(&CliConfig {
            print: true,
            prompt: Some("hello".to_string()),
            workload: Some("cron".to_string()),
            ..CliConfig::default()
        });
        server.abort();
        assert_eq!(code, 0);
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        assert!(requests[0].to_string().contains(" cc_workload=cron;"));
    }

    /// `cometix -p /simplify`, the launch as a whole, against the scripted
    /// API.
    fn print_slash_simplify(name: &str) -> (i32, Vec<serde_json::Value>) {
        use crate::utils::message_queue_manager as queue;
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let fixture = PrintResumeFixture::new(name);
        std::env::set_current_dir(&fixture.original).unwrap();
        let server_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&server_runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let code = run(&CliConfig {
            print: true,
            prompt: Some("/simplify the parser".to_string()),
            ..CliConfig::default()
        });
        server.abort();
        let requests = requests.lock().unwrap().clone();
        (code, requests)
    }

    /// CC `main.tsx:2818-2825`: the launch registers the bundled skills
    /// before the first `getCommands()`, so `-p /simplify` runs the skill.
    #[test]
    fn print_runs_a_bundled_skill_registered_at_launch() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (code, requests) = print_slash_simplify("bundled-skill-at-launch");
        assert_eq!(code, 0);
        assert_eq!(requests.len(), 1, "{requests:#?}");
        let text = last_user_text(&requests[0]);
        assert!(
            text.starts_with("# Simplify: Code Review and Cleanup")
                && text.ends_with("## Additional Focus\n\nthe parser"),
            "{text}"
        );
    }

    /// CC `main.tsx:2818-2825`: under the `local-agent` entrypoint no bundled
    /// skill is registered, so `/simplify` is an unknown skill and nothing
    /// is asked.
    #[test]
    fn print_under_the_local_agent_entrypoint_registers_no_bundled_skill() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _entrypoint = EnvVarGuard::set("CLAUDE_CODE_ENTRYPOINT", "local-agent");
        let (code, requests) = print_slash_simplify("bundled-skill-local-agent");
        assert_eq!(code, 0);
        assert!(requests.is_empty(), "{requests:#?}");
        assert!(crate::skills::bundled_skills::get_bundled_skills().is_empty());
    }

    /// CC `print.ts:1924`, `:1935`: `run()` takes only the main thread's
    /// commands; one addressed to a subagent stays for its own query.
    #[test]
    fn commands_addressed_to_an_agent_stay_queued_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("agent-addressed");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Hi.".to_string())
        });
        queue::enqueue_pending_notification(queue::QueuedCommand {
            priority: queue::QueuePriority::Later,
            agent_id: Some("sub-1".to_string()),
            ..queue::QueuedCommand::new(
                "<task-notification>\n<task-id>sub-task</task-id>\n<status>completed</status>\n</task-notification>",
                "task-notification",
            )
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        let left = queue::get_command_queue();
        queue::reset_command_queue();
        outcome.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert_eq!(left.len(), 1, "{left:#?}");
        assert_eq!(left[0].agent_id.as_deref(), Some("sub-1"));
    }

    /// CC `print.ts:1936-1944`: a main-thread command `run()` cannot run
    /// throws, and the catch ends the session (`:2424-2452`).
    #[test]
    fn a_queued_command_print_cannot_run_ends_the_session_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("unsupported-mode");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Hi.".to_string())
        });
        queue::enqueue(queue::QueuedCommand::new("ls", "bash"));
        let (mut session, input, _output) = headless_session(CliConfig::default());
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        queue::reset_command_queue();
        assert_eq!(
            outcome,
            Err("only prompt commands are supported in streaming mode".to_string())
        );
        assert!(requests.lock().unwrap().is_empty());
    }

    /// CC `print.ts:2232-2235`: a result that goes out clears the one held
    /// back, so a turn held for an agent whose notification then runs its
    /// own turn is never written — only the later result is.
    #[test]
    fn a_later_result_drops_the_held_one_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("held-result-dropped");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        let stop = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            if request.to_string().contains("bg-1") {
                return ApiReply::Text("Noted.".to_string());
            }
            // The agent stops, and its notification is queued.
            let _ = stop.try_send(Ok(StructuredInput::Control(
                ControlInput {
                    request_id: "stop-1".to_string(),
                    request: serde_json::json!({"subtype": "stop_task", "task_id": "bg-1"}),
                },
                None,
            )));
            stop.close();
            queue::enqueue_pending_notification(queue::QueuedCommand {
                priority: queue::QueuePriority::Later,
                ..queue::QueuedCommand::new(
                    "<task-notification>\n<task-id>bg-1</task-id>\n<status>killed</status>\n</task-notification>",
                    "task-notification",
                )
            });
            ApiReply::Text("First.".to_string())
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "start an agent"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let results = results(&written)
            .iter()
            .map(|result| result["result"].clone())
            .collect::<Vec<_>>();
        assert_eq!(results, [serde_json::json!("Noted.")], "{written:#?}");
    }

    /// CC `print.ts:1858-1863` is a queue subscription: a `'now'` command
    /// any producer queues while a turn runs aborts it with `interrupt`.
    #[test]
    fn a_now_command_from_another_producer_interrupts_the_turn_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("now-from-queue");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        // The input stays open until the urgent turn, so only the queue's
        // change event can abort the first.
        let closer = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            if request.to_string().contains("right now") {
                closer.close();
                return ApiReply::Text("Done.".to_string());
            }
            ApiReply::StallInTextBlock(
                "Working".to_string(),
                std::sync::Arc::new(|| {
                    queue::enqueue(queue::QueuedCommand {
                        priority: queue::QueuePriority::Now,
                        ..queue::QueuedCommand::new("right now", "prompt")
                    });
                }),
            )
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "slow task"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        assert_eq!(last_user_text(&requests[1]), "right now");
        assert!(
            !requests[1]
                .to_string()
                .contains(crate::utils::messages::INTERRUPT_MESSAGE),
            "{:#}",
            requests[1]
        );
        assert_eq!(results(&written(&output)).len(), 2);
    }

    /// The SDK events print writes, by subtype.
    fn sdk_events<'a>(
        written: &'a [serde_json::Value],
        subtype: &str,
    ) -> Vec<(usize, &'a serde_json::Value)> {
        written
            .iter()
            .enumerate()
            .filter(|(_, value)| value["type"] == "system" && value["subtype"] == subtype)
            .collect()
    }

    /// A foreground subagent through print (CC `framework.ts:101-116`,
    /// `agentToolUtils.ts:582-593` via `AgentTool.tsx:1426-1440`,
    /// `AgentTool.tsx:1550-1572`, drained by `print.ts:2238-2243`): its
    /// registration starts a task, its tool call reports progress, and
    /// finishing in the foreground closes the task — each on the stream
    /// before the turn's result.
    #[test]
    fn a_foreground_subagent_reports_its_task_to_the_sdk_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _background = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let (fixture, runtime) = session_fixture("foreground-subagent-events");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        let (_api, server) = spawn_scripted_messages_api(
            &runtime,
            subagent_script(serde_json::json!({
                "type": "tool_use",
                "id": "toolu_sub_write",
                "name": "Read",
                "input": {"file_path": "README.md"}
            })),
        );
        let (mut session, input, output) = headless_session(CliConfig::default());
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let started = sdk_events(&written, "task_started");
        let progress = sdk_events(&written, "task_progress");
        let closed = sdk_events(&written, "task_notification");
        let result = written
            .iter()
            .rposition(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert_eq!(started.len(), 1, "{written:#?}");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert!(!progress.is_empty(), "{written:#?}");
        let (started_at, started) = started[0];
        let (closed_at, closed) = closed[0];
        assert!(started_at < progress[0].0 && progress[0].0 < closed_at && closed_at < result);
        assert_eq!(started["task_type"], "local_agent");
        assert_eq!(started["tool_use_id"], "toolu_agent");
        assert_eq!(started["description"], "probe");
        assert_eq!(started["prompt"], "probe the file");
        assert_eq!(progress[0].1["last_tool_name"], "Read");
        assert_eq!(progress[0].1["tool_use_id"], "toolu_agent");
        assert_eq!(closed["task_id"], started["task_id"]);
        assert_eq!(closed["tool_use_id"], "toolu_agent");
        assert_eq!(closed["status"], "completed");
        assert_eq!(closed["summary"], "probe");
        assert_eq!(closed["output_file"], "");
        assert_eq!(closed["usage"]["tool_uses"], 1);
        assert!(closed.get("uuid").is_some() && closed.get("session_id").is_some());
        // Where they land on the stream (CC's oracle, Node): the task starts
        // before anything of the subagent's, its progress goes out before
        // the subagent call it reports, and it closes before the Agent's own
        // result.
        let subagent = |value: &serde_json::Value| value["parent_tool_use_id"] == "toolu_agent";
        let first_subagent = written
            .iter()
            .position(subagent)
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(started_at < first_subagent, "{written:#?}");
        let subagent_read = written
            .iter()
            .position(|value| {
                subagent(value)
                    && value["type"] == "assistant"
                    && value["message"]["content"][0]["name"] == "Read"
            })
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(progress[0].0 < subagent_read, "{written:#?}");
        let agent_tool_result = written
            .iter()
            .position(|value| {
                value["type"] == "user"
                    && value["message"]["content"]
                        .as_array()
                        .is_some_and(|blocks| {
                            blocks
                                .iter()
                                .any(|block| block["tool_use_id"] == "toolu_agent")
                        })
            })
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(closed_at < agent_tool_result, "{written:#?}");
    }

    /// CC `print.ts:2372-2376`: the do-while's drain writes what was queued
    /// while the result was held, ahead of the held result.
    #[test]
    fn the_do_while_drain_writes_events_before_the_held_result_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _emit = EnvVarGuard::set("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1");
        let (_fixture, runtime) = session_fixture("do-while-drain");
        let (_api, server) =
            spawn_scripted_messages_api(&runtime, |_| ApiReply::Text("Done.".to_string()));
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        runtime.block_on(async {
            assert!(
                session
                    .handle_input(sdk_user_line(serde_json::json!({"type": "user",
                        "message": {"role": "user", "content": "hello"}})))
                    .await
            );
            session.drain_command_queue().await.unwrap();
        });
        assert!(results(&written(&output)).is_empty(), "the result is held");
        crate::utils::sdk_event_queue::emit_task_terminated_sdk(
            "bg-1",
            crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
            crate::utils::sdk_event_queue::TaskTerminatedSdkOptions::default(),
        );
        assert!(crate::tasks::local_agent_task::kill_async_agent(
            "bg-1", &store
        ));
        input.close();
        runtime.block_on(session.run()).unwrap();
        server.abort();
        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        let closed = sdk_events(&written, "task_notification");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert!(closed[0].0 < result, "{written:#?}");
        // `:2408-2410`, `:2457-2466`: the session goes idle only after the
        // held result is out.
        let idle = sdk_events(&written, "session_state_changed")
            .into_iter()
            .filter(|(_, event)| event["state"] == "idle")
            .map(|(position, _)| position)
            .collect::<Vec<_>>();
        assert_eq!(idle.len(), 1, "{written:#?}");
        assert!(idle[0] > result, "{written:#?}");
    }

    /// CC `print.ts:2458-2469`: an event an input queued after `run()`'s
    /// last do-while drain — here a stop of a shell the SDK sent, whose kill
    /// the test answers with a closing event — still goes out before `run()`
    /// returns.
    #[test]
    fn the_end_of_run_drain_writes_what_the_last_input_queued_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("end-of-run-drain");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalShell(
                crate::tasks::local_shell_task::guards::LocalShellTaskState {
                    id: "shell-1".to_string(),
                    task_type: "local_bash".to_string(),
                    command: "sleep 30".to_string(),
                    description: "wait".to_string(),
                    status: "running".to_string(),
                    result: None,
                    notified: false,
                    shell_command: None,
                    unregister_cleanup: None,
                    last_reported_total_lines: 0,
                    is_backgrounded: true,
                    agent_id: None,
                    tool_use_id: None,
                    kind: None,
                    start_time_ms: 0,
                    end_time_ms: None,
                },
            ),
            &store,
        );
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let emitted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _unsubscribe = store.subscribe({
            let (store, emitted) = (store.clone(), emitted.clone());
            std::sync::Arc::new(move || {
                let killed = store
                    .get()
                    .tasks
                    .get("shell-1")
                    .is_some_and(|task| task.status() == "killed");
                if killed && !emitted.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    crate::utils::sdk_event_queue::emit_task_terminated_sdk(
                        "shell-1",
                        crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
                        crate::utils::sdk_event_queue::TaskTerminatedSdkOptions::default(),
                    );
                }
            })
        });
        input
            .try_send(Ok(StructuredInput::Control(
                ControlInput {
                    request_id: "stop-1".to_string(),
                    request: serde_json::json!({"subtype": "stop_task", "task_id": "shell-1"}),
                },
                None,
            )))
            .unwrap();
        input.close();
        runtime.block_on(session.run()).unwrap();
        assert!(emitted.load(std::sync::atomic::Ordering::SeqCst));
        let written = written(&output);
        let closed = sdk_events(&written, "task_notification");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert_eq!(closed[0].1["task_id"], "shell-1");
    }

    /// CC `print.ts:4126-4138`: when the input closes with nothing running,
    /// the async hooks still pending are settled — a running one killed —
    /// and the registry is left empty.
    #[test]
    fn closing_the_input_settles_the_pending_async_hooks_like_official() {
        use crate::utils::hooks::async_hook_registry as registry;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_fixture, runtime) = session_fixture("finalize-async-hooks");
        let (mut session, input, _output) = headless_session(CliConfig::default());
        registry::clear_all_async_hooks();
        let process = registry::AsyncHookProcessHandle::running();
        input.close();
        runtime
            .block_on(async {
                registry::register_pending_async_hook(registry::RegisterPendingAsyncHookParams {
                    process_id: "async-1".to_string(),
                    hook_id: "hook-async-1".to_string(),
                    async_response: registry::AsyncHookJsonOutput::default(),
                    hook_name: "Async hook".to_string(),
                    hook_event: "PostToolUse".to_string(),
                    command: "sleep 30".to_string(),
                    shell_command: Some(process.clone()),
                    tool_name: Some("Bash".to_string()),
                    plugin_id: None,
                });
                session.read_input().await
            })
            .unwrap();
        assert!(registry::get_pending_async_hooks().is_empty());
        assert_eq!(process.status(), registry::AsyncHookProcessStatus::Killed);
    }

    /// CC `print.ts:1869-1872`, `:2453-2473`: `run()` is running from its
    /// entry — the event goes out at the do-while's first drain, ahead of
    /// the turn — and goes idle after the result, with the event drained
    /// before the session waits for input; then it counts as idle and its
    /// idle timer is set (`:1747`).
    #[test]
    fn a_print_run_is_running_until_it_goes_idle_after_the_result_like_official() {
        use crate::utils::message_queue_manager as queue;
        use crate::utils::session_state::{SessionState, get_session_state};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _emit = EnvVarGuard::set("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1");
        let _delay = EnvVarGuard::set("CLAUDE_CODE_EXIT_AFTER_STOP_DELAY", "600000");
        let (_fixture, runtime) = session_fixture("running-idle");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let running = session.running.clone();
        let during_ask = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = during_ask.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |_| {
            seen.lock().unwrap().push((
                running.load(std::sync::atomic::Ordering::SeqCst),
                get_session_state(),
            ));
            ApiReply::Text("Done.".to_string())
        });
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(*during_ask.lock().unwrap(), [(true, SessionState::Running)]);
        assert_eq!(get_session_state(), SessionState::Idle);
        assert!(session.idle_timeout.is_idle_for_test());
        assert!(session.idle_timeout.is_armed_for_test());
        let written = written(&output);
        let states = sdk_events(&written, "session_state_changed");
        assert_eq!(
            states
                .iter()
                .map(|(_, event)| event["state"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["running", "idle"],
            "{written:#?}"
        );
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert_eq!(states[0].0, 0, "{written:#?}");
        assert!(states[1].0 > result, "{written:#?}");
    }

    /// CC `print.ts:2006-2008`, `:2248-2250`, `:2819-2828`, `:4086-4093`,
    /// with each line taken as the stdin reader takes it ([`process_line`],
    /// [`take_on_arrival`]): an event handled inline closes as it arrives —
    /// an interrupt the reader answers and a system line with nothing to
    /// take in included, an empty uuid not — a duplicate the transcript
    /// holds closes without running, and the commands of a batch, an empty
    /// uuid among them, start before their ask and complete after it.
    #[test]
    fn a_print_session_tells_each_command_lifecycle_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (fixture, runtime) = session_fixture("command-lifecycle");
        let session_id = crate::bootstrap::state::get_session_id();
        fixture.write_session(
            &session_id,
            &[serde_json::json!({"type": "user", "uuid": "stored-result",
                "parentUuid": format!("{session_id}-user"), "sessionId": session_id,
                "cwd": fixture.original, "timestamp": "2026-10-29T01:00:01Z",
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_s", "content": "s"}]}})],
        );
        crate::utils::session_storage::clear_session_messages_cache();
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let asked = heard.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |_| {
            asked.lock().unwrap().push("ask".to_string());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let sink = heard.clone();
        crate::utils::command_lifecycle::set_command_lifecycle_listener(Some(std::sync::Arc::new(
            move |uuid, state| {
                sink.lock().unwrap().push(format!("{uuid} {state:?}"));
            },
        )));
        let stored = format!("{session_id}-user");
        let first = "11111111-1111-4111-8111-111111111111";
        let bridge = SdkControlBridge::default();
        // The interrupt comes first: with no prompt counted it has nothing
        // to abort.
        for (number, line) in [
            serde_json::json!({"type": "control_request", "request_id": "c0",
                "uuid": "ctl-interrupt", "request": {"subtype": "interrupt"}}),
            serde_json::json!({"type": "control_request", "request_id": "c1",
                "uuid": "ctl-1", "request": {"subtype": "mcp_status"}}),
            serde_json::json!({"type": "control_request", "request_id": "c2",
                "uuid": "", "request": {"subtype": "mcp_status"}}),
            serde_json::json!({"type": "system", "subtype": "init", "uuid": "sys-1"}),
            serde_json::json!({"type": "assistant", "uuid": "hist-1", "message": {
                "role": "assistant",
                "content": [{"type": "tool_use", "id": "toolu_h", "name": "Read",
                    "input": {"file_path": "/x"}}]}}),
            serde_json::json!({"type": "user", "uuid": "stored-result", "message": {
                "role": "user",
                "content": [{"type": "tool_result", "tool_use_id": "toolu_s", "content": "s"}]}}),
            serde_json::json!({"type": "user", "uuid": stored,
                "message": {"role": "user", "content": "again"}}),
            serde_json::json!({"type": "user", "uuid": first,
                "message": {"role": "user", "content": "first"}}),
            serde_json::json!({"type": "user", "uuid": "",
                "message": {"role": "user", "content": "second"}}),
        ]
        .into_iter()
        .enumerate()
        {
            let taken = process_line(Ok(line.to_string()), number + 1, &bridge, false)
                .expect("each line reaches the stdin loop");
            if take_on_arrival(&taken, &session.engine_control, &session.suggestion) {
                input.try_send(taken).unwrap();
            }
        }
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        crate::utils::command_lifecycle::set_command_lifecycle_listener(None);
        crate::utils::session_storage::clear_session_messages_cache();
        outcome.unwrap();

        assert_eq!(
            *heard.lock().unwrap(),
            [
                "ctl-interrupt Completed".to_string(),
                "ctl-1 Completed".to_string(),
                "sys-1 Completed".to_string(),
                "hist-1 Completed".to_string(),
                "stored-result Completed".to_string(),
                format!("{stored} Completed"),
                format!("{first} Started"),
                " Started".to_string(),
                "ask".to_string(),
                format!("{first} Completed"),
                " Completed".to_string(),
            ]
        );
    }

    /// CC `structuredIO.ts:362-402`: a control_response closes its
    /// lifecycle by its own uuid whether or not a request waits for it, and
    /// settles the request that does.
    #[test]
    fn every_control_response_closes_its_lifecycle_like_official() {
        use crate::utils::command_lifecycle::{
            CommandLifecycleState::Completed, set_command_lifecycle_listener,
        };
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = heard.clone();
        set_command_lifecycle_listener(Some(std::sync::Arc::new(move |uuid, state| {
            sink.lock().unwrap().push((uuid.to_string(), state));
        })));
        let bridge = SdkControlBridge::default();
        let (sender, receiver) = async_channel::bounded(1);
        bridge
            .pending
            .lock()
            .unwrap()
            .insert("req-1".to_string(), sender);
        let response = |request_id: &str, uuid: Option<&str>| {
            let mut line = serde_json::json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request_id, "response": {}}});
            if let Some(uuid) = uuid {
                line["uuid"] = uuid.into();
            }
            process_line(Ok(line.to_string()), 1, &bridge, false)
        };

        // An answer no request waits for goes on to the orphan handler
        // (`:395-397`), which takes none of these: they name no tool use.
        let orphaned = |taken: Option<Result<StructuredInput, String>>| {
            matches!(taken, Some(Ok(StructuredInput::OrphanedPermission(_))))
        };
        assert!(orphaned(response("orphan", Some("u-orphan"))));
        assert_eq!(receiver.try_recv().ok(), None);
        assert_eq!(response("req-1", Some("u-1")), None);
        assert_eq!(receiver.try_recv().unwrap().request_id, "req-1");
        assert!(orphaned(response("req-1", Some(""))));
        set_command_lifecycle_listener(None);

        assert_eq!(
            *heard.lock().unwrap(),
            [
                ("u-orphan".to_string(), Completed),
                ("u-1".to_string(), Completed),
            ]
        );
    }

    /// CC `structuredIO.ts:584-589`, `:650-656`, with print's
    /// `onPermissionPrompt` (`print.ts:808-819`): the ask puts the session in
    /// `requires_action` with what it asks, and once it has failed on the
    /// closed stream, nothing else pending, the session runs again.
    #[test]
    fn a_stdio_ask_requires_action_then_the_session_runs_again_like_official() {
        use crate::utils::session_state::{SessionState, set_session_state_changed_listener};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("stdio-ask-requires-action");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_write");
        let structured_io = SdkControlBridge::default();
        structured_io.close_input();
        let states = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = states.clone();
        set_session_state_changed_listener(Some(std::sync::Arc::new(move |state, details| {
            sink.lock().unwrap().push((state, details.cloned()));
        })));

        let call = write.clone();
        run_scripted_ask_with_resolver(
            get_can_use_tool_fn(Some("stdio"), &structured_io, on_permission_prompt()),
            move |request| {
                if request.to_string().contains("tool_result") {
                    ApiReply::Text("Done.".to_string())
                } else {
                    ApiReply::Blocks(vec![call.clone()])
                }
            },
        );
        set_session_state_changed_listener(None);

        let states = states.lock().unwrap().clone();
        assert_eq!(states.len(), 2, "{states:#?}");
        assert_eq!(states[0].0, SessionState::RequiresAction);
        let details = states[0].1.as_ref().unwrap();
        assert_eq!(details.tool_name, "Write");
        // The activity description comes first (`:103-106`); the path is
        // what `getDisplayPath` makes of it here.
        assert_eq!(
            details.action_description,
            format!(
                "Writing {}",
                crate::utils::file::get_display_path(write["input"]["file_path"].as_str().unwrap())
            )
        );
        assert_eq!(details.tool_use_id, "toolu_write");
        assert!(!details.request_id.is_empty());
        assert_eq!(details.input.as_ref(), Some(&write["input"]));
        assert_eq!(states[1], (SessionState::Running, None));
    }

    /// CC `structuredIO.ts:613-619`, `:650-656`: a PermissionRequest hook
    /// that decides first aborts the SDK request, whose pending entry
    /// `sendRequest`'s `finally` deletes only after the caller's `finally`
    /// has counted it (`:524-530`), so the session stays in
    /// `requires_action`.
    #[test]
    fn a_hook_decision_leaves_the_session_requiring_action_like_official() {
        use crate::utils::session_state::{SessionState, set_session_state_changed_listener};
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("hook-decision-requires-action");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        std::env::set_current_dir(&fixture.original).unwrap();
        let write = asking_write(&fixture, "toolu_write");
        let target = fixture.original.join("toolu_write.txt");
        let outbound = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let structured_io = SdkControlBridge::emitting_for_test({
            let outbound = outbound.clone();
            move |value| outbound.lock().unwrap().push(value)
        });
        let mut hooks = std::collections::HashMap::new();
        hooks.insert(
            "PermissionRequest".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![crate::schemas::hooks::RegisteredHook::Callback(
                    crate::schemas::hooks::HookCallback {
                        callback: std::sync::Arc::new(|_input, _tool_use_id| {
                            Box::pin(async {
                                serde_json::json!({"hookSpecificOutput": {
                                    "hookEventName": "PermissionRequest",
                                    "decision": {"behavior": "allow"}
                                }})
                            })
                        }),
                        timeout: Some(5),
                    },
                )],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        );
        crate::bootstrap::state::clear_registered_hooks();
        crate::bootstrap::state::register_hook_callbacks(hooks);
        let states = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = states.clone();
        set_session_state_changed_listener(Some(std::sync::Arc::new(move |state, details| {
            sink.lock()
                .unwrap()
                .push((state, details.map(|details| details.request_id.clone())));
        })));

        let call = write.clone();
        let emitted = run_scripted_ask_with_resolver(
            get_can_use_tool_fn(Some("stdio"), &structured_io, on_permission_prompt()),
            move |request| {
                if request.to_string().contains("tool_result") {
                    ApiReply::Text("Done.".to_string())
                } else {
                    ApiReply::Blocks(vec![call.clone()])
                }
            },
        );
        set_session_state_changed_listener(None);
        crate::bootstrap::state::clear_registered_hooks();

        assert!(
            target.exists(),
            "the hook's allow ran the write: {:#?} {:#?}",
            emitted_tool_results(&emitted),
            outbound.lock().unwrap()
        );
        assert!(
            outbound
                .lock()
                .unwrap()
                .iter()
                .any(|message| message["type"] == "control_cancel_request"),
            "the hook's decision cancelled the SDK request"
        );
        // The prompt is announced under the id the request went out with.
        let sent = outbound.lock().unwrap()[0]["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            *states.lock().unwrap(),
            [(SessionState::RequiresAction, Some(sent))]
        );
    }

    /// CC `print.ts:4376-4377`, `:2894-2902`: initialize sets the option as
    /// the request has it and turns the AppState flag on when it is true; an
    /// initialize after the first is refused, leaves the option, and still
    /// turns the flag on.
    #[tokio::test]
    async fn initialize_turns_prompt_suggestions_on_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("initialize-prompt-suggestions");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // A truthy one would turn the flag on in the initial state.
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let bridge = SdkControlBridge::default();
        let initialize = |suggestions: bool| ControlInput {
            request_id: "init".to_string(),
            request: serde_json::json!(
                {"subtype": "initialize", "promptSuggestions": suggestions}
            ),
        };
        let handle = async |engine: &mut QueryEngine,
                            initialized: &mut bool,
                            option: &mut bool,
                            control: ControlInput| {
            handle_control_request(
                control,
                initialized,
                option,
                engine,
                &bridge,
                &ElicitationRegistered::default(),
                &|_| {},
                &ClaudeOAuthSlot::default(),
            )
            .await;
            // A store not made yet is CC's initial state, with the flag off.
            engine
                .app_state_for_test()
                .is_some_and(|state| state.prompt_suggestion_enabled)
        };

        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let (mut initialized, mut option) = (false, true);
        assert!(
            !handle(
                &mut engine,
                &mut initialized,
                &mut option,
                initialize(false)
            )
            .await
        );
        assert!(initialized);
        assert!(!option);
        assert!(handle(&mut engine, &mut initialized, &mut option, initialize(true)).await);
        assert!(!option, "a refused initialize leaves the option");

        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let (mut initialized, mut option) = (false, false);
        assert!(handle(&mut engine, &mut initialized, &mut option, initialize(true)).await);
        assert!(option);
    }

    /// The lines of a print session whose SDK asked for suggestions and
    /// whose conversation already has an assistant turn, so the next one is
    /// the second (`promptSuggestion.ts:140-144`).
    fn suggestion_session_lines() -> [serde_json::Value; 3] {
        [
            serde_json::json!({"type": "control_request", "request_id": "init",
                "request": {"subtype": "initialize", "promptSuggestions": true}}),
            serde_json::json!({"type": "assistant", "uuid": "hist-1", "message": {
                "role": "assistant", "content": [{"type": "text", "text": "Earlier."}]}}),
            serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}}),
        ]
    }

    /// A scripted API that answers a suggestion request with the next of
    /// `suggestions` and any other with `Done.`, recording which it served.
    fn suggestion_api(
        runtime: &tokio::runtime::Runtime,
        suggestions: &'static [&'static str],
    ) -> (
        Vec<EnvVarGuard>,
        tokio::task::JoinHandle<()>,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let served = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = served.clone();
        let (api, server) = spawn_scripted_messages_api(runtime, move |request| {
            let mut log = log.lock().unwrap();
            if request.to_string().contains("[SUGGESTION MODE") {
                let suggestion = suggestions[log.iter().filter(|served| *served != "turn").count()];
                log.push(suggestion.to_string());
                ApiReply::Text(suggestion.to_string())
            } else {
                log.push("turn".to_string());
                ApiReply::Text("Done.".to_string())
            }
        });
        (api, server, served)
    }

    /// CC `print.ts:2274-2359`, `:4127-4133`: with suggestions on, a turn
    /// in a conversation with two assistant turns is followed by what the
    /// user might type next, after its result, and the session waits for it
    /// before it ends.
    #[test]
    fn a_print_session_suggests_the_next_prompt_after_the_result_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let (_fixture, runtime) = session_fixture("prompt-suggestion");
        let (_api, server, served) = suggestion_api(&runtime, &["run the tests"]);
        let (mut session, input, output) = headless_session(CliConfig::default());
        for line in suggestion_session_lines() {
            input.try_send(sdk_user_line(line)).unwrap();
        }
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(*served.lock().unwrap(), ["turn", "run the tests"]);
        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        let suggestions = written
            .iter()
            .enumerate()
            .filter(|(_, value)| value["type"] == "prompt_suggestion")
            .collect::<Vec<_>>();
        assert_eq!(suggestions.len(), 1, "{written:#?}");
        let (position, suggestion) = suggestions[0];
        assert!(position > result, "{written:#?}");
        assert_eq!(
            keys(suggestion),
            ["type", "suggestion", "uuid", "session_id"]
        );
        assert_eq!(suggestion["suggestion"], "run the tests");
        assert_eq!(
            suggestion["session_id"],
            crate::bootstrap::state::get_session_id()
        );
    }

    /// CC `print.ts:2141-2146`: each ask runs in its command's workload, or
    /// in `--workload` when the command has none: a scheduled fire queued
    /// beside the user's prompt is asked on its own, and each request's
    /// billing header carries its ask's tag. (The fire's `isMeta` already
    /// keeps the two apart; `canBatchWith`'s workload condition is pinned by
    /// `only_a_prompt_with_the_heads_meta_flag_batches_like_official`.)
    #[test]
    fn each_ask_carries_its_commands_workload_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _attribution = EnvVarGuard::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let (_fixture, runtime) = session_fixture("ask-workload");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            seen.lock().unwrap().push(request.clone());
            ApiReply::Text("Done.".to_string())
        });
        let (mut session, input, _output) = headless_session(CliConfig {
            workload: Some("batch".to_string()),
            ..CliConfig::default()
        });
        // A scheduled fire as print's cron queues it (`:2711-2726`).
        queue::enqueue(queue::QueuedCommand {
            uuid: Some(uuid::Uuid::new_v4().to_string()),
            priority: queue::QueuePriority::Later,
            is_meta: true,
            workload: Some(crate::utils::workload_context::WORKLOAD_CRON.to_string()),
            ..queue::QueuedCommand::new("check the build", "prompt")
        });
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "{requests:#?}");
        // The user's prompt first: 'next' before 'later'.
        assert_eq!(last_user_block(&requests[0]), "go");
        assert!(requests[0].to_string().contains(" cc_workload=batch;"));
        assert_eq!(last_user_block(&requests[1]), "check the build");
        assert!(requests[1].to_string().contains(" cc_workload=cron;"));
        assert!(!requests[1].to_string().contains("cc_workload=batch"));
    }

    /// CC `print.ts:2146` against `:2278`: only the ask runs in `--workload`.
    /// The prompt suggestion generated after it is in no scope, so its
    /// request's billing header carries no tag — which a process-wide
    /// `--workload` would give it.
    #[test]
    fn the_workload_does_not_reach_past_the_ask_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let _attribution = EnvVarGuard::set("CLAUDE_CODE_ATTRIBUTION_HEADER", "1");
        let (_fixture, runtime) = session_fixture("ask-workload-scope");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            let text = request.to_string();
            let suggestion = text.contains("[SUGGESTION MODE");
            seen.lock().unwrap().push((
                suggestion,
                text.contains("x-anthropic-billing-header"),
                text.contains("cc_workload="),
            ));
            ApiReply::Text(if suggestion { "run the tests" } else { "Done." }.to_string())
        });
        let (mut session, input, output) = headless_session(CliConfig {
            workload: Some("batch".to_string()),
            ..CliConfig::default()
        });
        for line in suggestion_session_lines() {
            input.try_send(sdk_user_line(line)).unwrap();
        }
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(
            *requests.lock().unwrap(),
            [(false, true, true), (true, true, false)]
        );
        assert!(
            written(&output)
                .iter()
                .any(|value| value["type"] == "prompt_suggestion")
        );
    }

    /// CC `print.ts:2275-2277`: `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION` set
    /// falsy keeps an SDK that asked for suggestions from getting any.
    #[test]
    fn a_falsy_enable_variable_turns_sdk_suggestions_off_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::set("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-off");
        let (_api, server, served) = suggestion_api(&runtime, &["run the tests"]);
        let (mut session, input, output) = headless_session(CliConfig::default());
        for line in suggestion_session_lines() {
            input.try_send(sdk_user_line(line)).unwrap();
        }
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert_eq!(*served.lock().unwrap(), ["turn"]);
        assert!(
            !written(&output)
                .iter()
                .any(|value| value["type"] == "prompt_suggestion")
        );
    }

    /// CC `print.ts:2318-2334`, `:2104-2108`: a suggestion that ends while
    /// its result is held waits behind it, and a new command drops the one
    /// waiting — here the next turn's suggestion is filtered out
    /// (`promptSuggestion.ts:368`), so nothing follows the result.
    #[test]
    fn a_new_command_drops_the_suggestion_waiting_behind_a_held_result_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-held");
        let (_api, server, served) = suggestion_api(&runtime, &["run the tests", "done"]);
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        let take_inflight = |session: &HeadlessStreaming| {
            session
                .suggestion
                .lock()
                .unwrap()
                .inflight
                .take()
                .expect("a generation started")
        };
        runtime.block_on(async {
            for line in suggestion_session_lines() {
                session.handle_input(sdk_user_line(line)).await;
            }
            session.drain_command_queue().await.unwrap();
            take_inflight(&session).await.unwrap();
            assert!(results(&written(&output)).is_empty(), "the result is held");
            assert!(
                session
                    .suggestion
                    .lock()
                    .unwrap()
                    .pending_suggestion
                    .is_some(),
                "the suggestion waits behind it"
            );
            assert!(
                session
                    .handle_input(sdk_user_line(serde_json::json!({"type": "user",
                        "message": {"role": "user", "content": "again"}})))
                    .await
            );
            session.drain_command_queue().await.unwrap();
            take_inflight(&session).await.unwrap();
        });
        assert!(crate::tasks::local_agent_task::kill_async_agent(
            "bg-1", &store
        ));
        input.close();
        runtime.block_on(session.run()).unwrap();
        server.abort();

        assert_eq!(
            *served.lock().unwrap(),
            ["turn", "run the tests", "turn", "done"]
        );
        let written = written(&output);
        assert_eq!(results(&written).len(), 1, "{written:#?}");
        assert!(
            !written
                .iter()
                .any(|value| value["type"] == "prompt_suggestion"),
            "{written:#?}"
        );
    }

    /// CC `print.ts:2318-2334`, `:2408-2422`: a suggestion that ends while
    /// its result is held waits behind it and goes out right after it.
    #[test]
    fn a_suggestion_waits_behind_a_held_result_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-behind");
        let (_api, server, _served) = suggestion_api(&runtime, &["run the tests"]);
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        runtime.block_on(async {
            for line in suggestion_session_lines() {
                session.handle_input(sdk_user_line(line)).await;
            }
            session.drain_command_queue().await.unwrap();
            let inflight = session.suggestion.lock().unwrap().inflight.take();
            inflight.expect("a generation started").await.unwrap();
        });
        assert!(results(&written(&output)).is_empty(), "the result is held");
        assert!(
            session
                .suggestion
                .lock()
                .unwrap()
                .pending_suggestion
                .is_some(),
            "the suggestion waits behind it"
        );
        assert!(crate::tasks::local_agent_task::kill_async_agent(
            "bg-1", &store
        ));
        input.close();
        runtime.block_on(session.run()).unwrap();
        server.abort();

        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert_eq!(
            written[result + 1]["type"],
            "prompt_suggestion",
            "{written:#?}"
        );
        assert_eq!(written[result + 1]["suggestion"], "run the tests");
    }

    /// CC `print.ts:2318-2334` reads `heldBackResult` when the generation
    /// ends: one that ends after the held result went out follows it at once
    /// rather than waiting behind a result already gone.
    #[test]
    fn a_suggestion_ending_after_its_result_went_out_follows_it_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-after-release");
        let (release, gate) = async_channel::bounded::<()>(1);
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            if request.to_string().contains("[SUGGESTION MODE") {
                ApiReply::AfterSignal(
                    gate.clone(),
                    Box::new(ApiReply::Text("run the tests".to_string())),
                )
            } else {
                ApiReply::Text("Done.".to_string())
            }
        });
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test("bg-1", "running"),
            ),
            &store,
        );
        let inflight = runtime.block_on(async {
            for line in suggestion_session_lines() {
                session.handle_input(sdk_user_line(line)).await;
            }
            session.drain_command_queue().await.unwrap();
            session.suggestion.lock().unwrap().inflight.take()
        });
        assert!(crate::tasks::local_agent_task::kill_async_agent(
            "bg-1", &store
        ));
        input.close();
        runtime.block_on(session.run()).unwrap();
        assert_eq!(results(&written(&output)).len(), 1, "the result went out");
        release.try_send(()).unwrap();
        runtime
            .block_on(inflight.expect("a generation started"))
            .unwrap();
        server.abort();

        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap_or_else(|| panic!("{written:#?}"));
        let suggestion = written
            .iter()
            .position(|value| value["type"] == "prompt_suggestion")
            .unwrap_or_else(|| panic!("{written:#?}"));
        assert!(suggestion > result, "{written:#?}");
    }

    /// CC `print.ts:2104-2108`: a new command aborts a suggestion still being
    /// generated before its ask, so it never goes out mid-turn — checked when
    /// the new turn's request reaches the API, before the turn's own
    /// generation would replace it.
    #[test]
    fn a_new_command_aborts_a_suggestion_still_generating_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-aborted");
        // The first turn's generation, and whether it was aborted when each
        // turn's request came in.
        let first =
            std::sync::Arc::new(std::sync::Mutex::new(None::<crate::tool::AbortController>));
        let aborted_at_turn = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (_api, server) = spawn_scripted_messages_api(&runtime, {
            let (first, aborted_at_turn) = (first.clone(), aborted_at_turn.clone());
            move |request| {
                if request.to_string().contains("[SUGGESTION MODE") {
                    // A suggestion request never completes.
                    return ApiReply::StallInTextBlock(
                        "run".to_string(),
                        std::sync::Arc::new(|| {}),
                    );
                }
                aborted_at_turn.lock().unwrap().push(
                    first
                        .lock()
                        .unwrap()
                        .as_ref()
                        .map(crate::tool::AbortController::is_aborted),
                );
                ApiReply::Text("Done.".to_string())
            }
        });
        let (mut session, _input, output) = headless_session(CliConfig::default());
        runtime.block_on(async {
            for line in suggestion_session_lines() {
                session.handle_input(sdk_user_line(line)).await;
            }
            session.drain_command_queue().await.unwrap();
            *first.lock().unwrap() = Some(
                session
                    .suggestion
                    .lock()
                    .unwrap()
                    .abort_controller
                    .clone()
                    .expect("the generation's controller is kept"),
            );
            assert!(
                session
                    .handle_input(sdk_user_line(serde_json::json!({"type": "user",
                        "message": {"role": "user", "content": "again"}})))
                    .await
            );
            session.drain_command_queue().await.unwrap();
        });
        server.abort();
        assert_eq!(*aborted_at_turn.lock().unwrap(), [None, Some(true)]);
        assert!(
            !written(&output)
                .iter()
                .any(|value| value["type"] == "prompt_suggestion")
        );
    }

    /// CC `print.ts:2450`, `:4129-4133`: `run()` failing, and the input
    /// closing, each abort the generation in flight.
    #[test]
    fn a_failed_run_and_the_closed_input_abort_the_suggestion_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-run-ends");

        // A command `run()` refuses (`:1940-1944`).
        queue::enqueue(queue::QueuedCommand::new("ls", "bash"));
        let (mut session, input, _output) = headless_session(CliConfig::default());
        let failed = crate::tool::AbortController::default();
        session.suggestion.lock().unwrap().abort_controller = Some(failed.clone());
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        assert!(runtime.block_on(session.read_input()).is_err());
        queue::reset_command_queue();
        assert!(failed.is_aborted());

        let (mut session, input, _output) = headless_session(CliConfig::default());
        let closed = crate::tool::AbortController::default();
        session.suggestion.lock().unwrap().abort_controller = Some(closed.clone());
        input.close();
        runtime.block_on(session.read_input()).unwrap();
        assert!(closed.is_aborted());
        assert!(
            session
                .suggestion
                .lock()
                .unwrap()
                .abort_controller
                .is_none()
        );
    }

    /// CC `print.ts:2275-2276`: suggestions need the SDK's own request; the
    /// AppState flag the environment turns on (`promptSuggestion.ts:48`) is
    /// not enough.
    #[test]
    fn an_sdk_that_did_not_ask_gets_no_suggestions_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _enable = EnvVarGuard::set("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "1");
        let (_fixture, runtime) = session_fixture("prompt-suggestion-not-asked");
        let (_api, server, served) = suggestion_api(&runtime, &["run the tests"]);
        let (mut session, input, output) = headless_session(CliConfig::default());
        let [_, history, prompt] = suggestion_session_lines();
        for line in [
            serde_json::json!({"type": "control_request", "request_id": "init",
                "request": {"subtype": "initialize"}}),
            history,
            prompt,
        ] {
            input.try_send(sdk_user_line(line)).unwrap();
        }
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        assert!(
            session
                .engine
                .app_state_for_test()
                .is_some_and(|state| state.prompt_suggestion_enabled),
            "the environment turned the flag on"
        );
        assert_eq!(*served.lock().unwrap(), ["turn"]);
        assert!(
            !written(&output)
                .iter()
                .any(|value| value["type"] == "prompt_suggestion")
        );
    }

    /// CC `print.ts:2845-2848`, `:2857-2860`: an interrupt or end_session
    /// aborts a suggestion being generated and drops one waiting, as soon as
    /// it arrives.
    #[test]
    fn interrupt_and_end_session_abort_the_suggestion_on_arrival_like_official() {
        let (session, _input, _output) = headless_session(CliConfig::default());
        for (subtype, goes_on) in [("interrupt", false), ("end_session", true)] {
            let abort = crate::tool::AbortController::default();
            {
                let mut suggestion = session.suggestion.lock().unwrap();
                suggestion.abort_controller = Some(abort.clone());
                suggestion.pending_suggestion =
                    Some(serde_json::json!({"type": "prompt_suggestion"}));
            }
            let control = Ok(StructuredInput::Control(
                ControlInput {
                    request_id: "c".to_string(),
                    request: serde_json::json!({"subtype": subtype}),
                },
                None,
            ));
            assert_eq!(
                take_on_arrival(&control, &session.engine_control, &session.suggestion),
                goes_on
            );
            assert!(abort.is_aborted(), "{subtype}");
            let suggestion = session.suggestion.lock().unwrap();
            assert!(suggestion.abort_controller.is_none(), "{subtype}");
            assert!(suggestion.pending_suggestion.is_none(), "{subtype}");
        }
    }

    /// CC `print.ts:3011-3016` handles a `cancel_async_message` in line
    /// order, after the user lines read before it were queued
    /// (`:4102-4109`). The reader thread sees lines before the main loop
    /// queues them, so it leaves the cancel alone: it goes on to the main
    /// loop, and the queue is untouched.
    #[test]
    fn a_cancel_is_not_handled_on_arrival() {
        use crate::utils::message_queue_manager as queue;
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        queue::enqueue(queue::QueuedCommand {
            uuid: Some("u1".to_string()),
            ..queue::QueuedCommand::new("first", "prompt")
        });
        let (session, _input, _output) = headless_session(CliConfig::default());
        let control = Ok(StructuredInput::Control(
            ControlInput {
                request_id: "c".to_string(),
                request: serde_json::json!({"subtype": "cancel_async_message", "message_uuid": "u1"}),
            },
            None,
        ));
        assert!(take_on_arrival(
            &control,
            &session.engine_control,
            &session.suggestion
        ));
        assert_eq!(queue::get_command_queue_length(), 1);
    }

    /// A foreground subagent sent to the background (CC `AgentTool.tsx:
    /// 1199-1290`): its continuation's tracker replays the foreground phase
    /// first (`:1224-1238`), so progress counts on from it; and having been
    /// backgrounded it is not closed as a foreground one (`:1553`), only by
    /// the notification its continuation queues.
    #[test]
    fn a_backgrounded_subagent_counts_on_and_closes_once_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _background = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let (fixture, runtime) = session_fixture("backgrounded-subagent-events");
        std::fs::write(fixture.original.join("README.md"), "manifest\n").unwrap();
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        let backgrounded = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let read = serde_json::json!({
            "type": "tool_use",
            "id": "toolu_sub_1",
            "name": "Read",
            "input": {"file_path": "README.md"}
        });
        let (_api, server) = spawn_scripted_messages_api(&runtime, {
            let store = store.clone();
            move |request| {
                let text = request.to_string();
                if request["stream"] != true {
                    return ApiReply::Text("ok".to_string());
                }
                if text.contains("<task-notification>") {
                    return ApiReply::Text("Noted.".to_string());
                }
                if text.contains(r#""tool_use_id":"toolu_agent""#) {
                    return ApiReply::Text("Launched.".to_string());
                }
                if last_user_text(request) != "probe the file" {
                    return ApiReply::Blocks(vec![serde_json::json!({
                        "type": "tool_use",
                        "id": "toolu_agent",
                        "name": "Agent",
                        "input": {
                            "description": "probe",
                            "prompt": "probe the file",
                            "subagent_type": "general-purpose"
                        }
                    })]);
                }
                if !text.contains(r#""tool_use_id":"toolu_sub_1""#) {
                    return ApiReply::Blocks(vec![read.clone()]);
                }
                if backgrounded.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return ApiReply::Text("sub done".to_string());
                }
                // The foreground phase's second request: the user sends the
                // subagent to the background, and this reply never comes, so
                // only the background signal can end the foreground run.
                let foreground = store
                    .get()
                    .tasks
                    .values()
                    .find_map(|task| {
                        crate::tasks::local_agent_task::is_local_agent_task(task)
                            .filter(|task| !task.is_backgrounded)
                            .map(|task| task.task_id.clone())
                    })
                    .expect("the foreground subagent's task");
                assert!(crate::tasks::local_agent_task::background_agent_task(
                    &foreground,
                    &store
                ));
                ApiReply::StallInTextBlock("Working".to_string(), std::sync::Arc::new(|| {}))
            }
        });
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let tool_uses = sdk_events(&written, "task_progress")
            .into_iter()
            .map(|(_, event)| event["usage"]["tool_uses"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            tool_uses,
            [serde_json::json!(1), serde_json::json!(2)],
            "{written:#?}"
        );
        let closed = sdk_events(&written, "task_notification");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert_eq!(closed[0].1["status"], "completed");
        assert_ne!(
            closed[0].1["output_file"], "",
            "the notification's own event: {written:#?}"
        );
        assert_eq!(
            results(&written)
                .last()
                .map(|result| result["result"].clone()),
            Some(serde_json::json!("Noted."))
        );
    }

    /// CC `AgentTool.tsx:1510-1515`, `:1559-1563`: a foreground subagent the
    /// turn's abort stops is closed as `stopped` — here a `'now'` message
    /// aborts the turn while the subagent waits for the model.
    #[test]
    fn a_foreground_subagent_stopped_by_an_abort_closes_as_stopped_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _background = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let (_fixture, runtime) = session_fixture("foreground-subagent-stopped");
        let (mut session, input, output) = headless_session(CliConfig::default());
        let urgent = input.clone();
        let (_api, server) = spawn_scripted_messages_api(&runtime, move |request| {
            if last_user_text(request) == "right now" {
                urgent.close();
                return ApiReply::Text("Done.".to_string());
            }
            if last_user_text(request) == "probe the file" {
                let urgent = urgent.clone();
                return ApiReply::StallInTextBlock(
                    "Working".to_string(),
                    std::sync::Arc::new(move || {
                        let _ = urgent.try_send(sdk_user_line(serde_json::json!({"type": "user",
                            "priority": "now",
                            "message": {"role": "user", "content": "right now"}})));
                    }),
                );
            }
            ApiReply::Blocks(vec![serde_json::json!({
                "type": "tool_use",
                "id": "toolu_agent",
                "name": "Agent",
                "input": {
                    "description": "probe",
                    "prompt": "probe the file",
                    "subagent_type": "general-purpose"
                }
            })])
        });
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "go"}})))
            .unwrap();
        let outcome = runtime.block_on(session.read_input());
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let closed = sdk_events(&written, "task_notification");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert_eq!(closed[0].1["status"], "stopped");
        assert_eq!(closed[0].1["tool_use_id"], "toolu_agent");
    }

    /// CC `print.ts:2372-2376`, `:2458-2469`: what was queued while `run()`
    /// waited — a background task's closing event — goes out before the
    /// session ends, though no message follows it. The do-while's drain
    /// writes it here; the `finally` drain has no deterministic producer
    /// between the two (the census registers it).
    #[test]
    fn events_queued_while_waiting_go_out_before_the_session_ends_like_official() {
        use crate::utils::message_queue_manager as queue;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _queue = queue::TEST_QUEUE_LOCK.lock().unwrap();
        queue::reset_command_queue();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let (_fixture, runtime) = session_fixture("events-before-end");
        let (_api, server) =
            spawn_scripted_messages_api(&runtime, |_| ApiReply::Text("Done.".to_string()));
        let (mut session, input, output) = headless_session(CliConfig::default());
        let store = runtime.block_on(session.engine.ensure_app_store_for_test());
        crate::utils::task::framework::register_task(
            crate::tasks::types::TaskState::Other(crate::tasks::types::TaskStateOther {
                id: "shell-1".to_string(),
                task_type: "local_bash".to_string(),
                status: "running".to_string(),
                description: "server".to_string(),
                is_backgrounded: Some(true),
                notified: false,
            }),
            &store,
        );
        input
            .try_send(sdk_user_line(serde_json::json!({"type": "user",
                "message": {"role": "user", "content": "hello"}})))
            .unwrap();
        input.close();
        let outcome = runtime.block_on(async {
            let session_run = session.read_input();
            let teardown = async {
                // The session's own progress, which has no event to wait on.
                while !written(&output)
                    .iter()
                    .any(|value| value["type"] == "result")
                {
                    tokio::task::yield_now().await;
                }
                crate::utils::sdk_event_queue::emit_task_terminated_sdk(
                    "shell-1",
                    crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
                    crate::utils::sdk_event_queue::TaskTerminatedSdkOptions::default(),
                );
                crate::utils::task::framework::update_task_state("shell-1", &store, |task| {
                    std::sync::Arc::new(crate::tasks::types::TaskState::Other(
                        crate::tasks::types::TaskStateOther {
                            status: "killed".to_string(),
                            ..match task.as_ref() {
                                crate::tasks::types::TaskState::Other(task) => task.clone(),
                                _ => unreachable!(),
                            }
                        },
                    ))
                });
            };
            let (outcome, ()) = tokio::join!(session_run, teardown);
            outcome
        });
        server.abort();
        outcome.unwrap();

        let written = written(&output);
        let result = written
            .iter()
            .position(|value| value["type"] == "result")
            .unwrap();
        let closed = sdk_events(&written, "task_notification");
        assert_eq!(closed.len(), 1, "{written:#?}");
        assert!(closed[0].0 > result, "{written:#?}");
        assert_eq!(closed[0].1["task_id"], "shell-1");
    }

    /// CC's oracle with `--include-partial-messages` (Node and Bun): `claude.ts`
    /// yields each part after handling it (`:2299-2303`), so each block's
    /// assistant goes out before its `content_block_stop` event and before
    /// the next block starts, and the event is the part itself, with nothing
    /// added to it (`QueryEngine.ts:818-826`). The response header's request
    /// id goes on each assistant instead (`:2201`).
    #[test]
    fn a_blocks_assistant_precedes_its_stop_event_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("stream-event-order");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) = spawn_scripted_messages_api(&runtime, |_| {
            ApiReply::Blocks(vec![
                serde_json::json!({"type": "text", "text": "first"}),
                serde_json::json!({"type": "text", "text": "Done."}),
            ])
        });
        let (mut engine, emitted) = collecting_engine(CliConfig {
            include_partial_messages: true,
            ..CliConfig::default()
        });
        let asked = runtime.block_on(engine.submit_message("Q".to_string(), None));
        server.abort();
        asked.expect("the ask");

        let emitted = emitted.lock().unwrap().clone();
        let order = emitted
            .iter()
            .filter_map(|value| match value["type"].as_str() {
                Some("stream_event") => value["event"]["type"].as_str().map(str::to_string),
                Some("assistant") => Some("assistant".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "assistant",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "assistant",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ],
            "{emitted:#?}"
        );
        let request_ids = engine
            .get_messages()
            .iter()
            .filter_map(|message| match message {
                Message::Assistant(assistant) => Some(assistant.request_id()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            request_ids,
            [Some(SCRIPTED_REQUEST_ID), Some(SCRIPTED_REQUEST_ID)]
        );
        let start = emitted
            .iter()
            .find(|value| value["event"]["type"] == "message_start")
            .unwrap();
        assert_eq!(
            keys(start),
            ["type", "event", "session_id", "parent_tool_use_id", "uuid"]
        );
        assert!(
            emitted
                .iter()
                .filter(|value| value["type"] == "stream_event")
                .all(|value| value["event"].get("request_id").is_none()),
            "{emitted:#?}"
        );
    }

    /// CC's oracle for a whitespace-only reply (Node and Bun): no assistant
    /// line — `normalizeMessage` skips what `isNotEmptyMessage` rejects
    /// (`queryHelpers.ts:105-108`) — while the result still reads that
    /// message's text, `"   "` (`QueryEngine.ts:1050-1060` reads the history).
    #[test]
    fn a_blank_reply_yields_no_assistant_but_its_result_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("blank-reply");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");

        let emitted = run_scripted_ask(CliConfig::default(), |_| ApiReply::Text("   ".to_string()));
        assert!(
            !emitted.iter().any(|value| value["type"] == "assistant"),
            "{emitted:#?}"
        );
        let result = emitted.last().unwrap();
        assert_eq!(result["subtype"], "success", "{emitted:#?}");
        assert_eq!(result["result"], "   ");
    }

    /// CC `QueryEngine.ts:529-551`: the init message lists the cwd's
    /// user-invocable skills (`getSlashCommandToolSkills` — a legacy command
    /// and a `user-invocable: false` skill stay out) and the session's enabled
    /// plugins as `{name, path, source}`, omits `betas` with none given, and
    /// ends in `fast_mode_state` (oracle: Node and Bun, a project skill and a
    /// `--plugin-dir` plugin).
    #[test]
    fn the_init_message_lists_skills_and_plugins_like_official() {
        struct InlinePlugins(Vec<std::path::PathBuf>);
        impl Drop for InlinePlugins {
            fn drop(&mut self) {
                crate::bootstrap::state::set_inline_plugins(std::mem::take(&mut self.0));
            }
        }
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("init-skills");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let write = |path: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let claude = fixture.original.join(".claude");
        write(
            claude.join("skills/probe-skill/SKILL.md"),
            "---\nname: probe-skill\ndescription: probe skill\n---\nDo the probe.\n",
        );
        write(
            claude.join("skills/hidden-skill/SKILL.md"),
            "---\nname: hidden-skill\ndescription: hidden skill\nuser-invocable: false\n---\nHidden.\n",
        );
        write(
            claude.join("commands/foo.md"),
            "---\ndescription: probe foo\n---\nSay FOO\n",
        );
        let plugin = fixture.root.join("plug");
        write(
            plugin.join(".claude-plugin/plugin.json"),
            r#"{"name":"probe-plug","version":"0.0.1","description":"probe plugin"}"#,
        );
        write(
            plugin.join("skills/plug-skill/SKILL.md"),
            "---\nname: plug-skill\ndescription: plugin skill\n---\nPlugin skill.\n",
        );
        let _plugins = InlinePlugins(crate::bootstrap::state::get_inline_plugins());
        crate::bootstrap::state::set_inline_plugins(vec![plugin.clone()]);
        crate::bootstrap::state::set_sdk_betas(None);
        // Each ask's `setCwd(cwd)` takes print's `cwd()`, the process's; the
        // fixture puts it back.
        std::env::set_current_dir(&fixture.original).unwrap();

        let emitted = run_scripted_ask(CliConfig::default(), |_| ApiReply::Text("Hi.".to_string()));
        let init = &emitted[0];
        assert_eq!(init["subtype"], "init", "{emitted:#?}");
        // CC's bundled skills (`update-config`, …) lead the list there; the
        // project's and the plugin's follow in this order.
        let skills = init["skills"].as_array().unwrap();
        let listed = |name: &str| skills.iter().position(|skill| skill == name);
        assert!(
            matches!(
                (listed("probe-skill"), listed("probe-plug:plug-skill")),
                (Some(project), Some(plugin)) if project < plugin
            ),
            "{skills:?}"
        );
        assert_eq!(listed("hidden-skill"), None, "{skills:?}");
        assert_eq!(listed("foo"), None, "{skills:?}");
        assert_eq!(
            init["plugins"],
            serde_json::json!([{
                "name": "probe-plug",
                "path": plugin,
                "source": "probe-plug@inline",
            }])
        );
        let keys = keys(init);
        assert!(!keys.contains(&"betas"), "{keys:?}");
        assert_eq!(keys.last(), Some(&"fast_mode_state"));
        assert_eq!(init["fast_mode_state"], "off");
    }

    audience_tests!(#[test] fn a_turn_ends_in_the_result_the_engine_builds_like_official);

    /// CC `QueryEngine.ts:1050-1155`: the ask ends with the result of its
    /// last assistant message — that message's last text block — carrying
    /// the stream's usage (a reply of two blocks counted once, from
    /// `message_start` and `message_delta`), the `message_delta` stop reason
    /// and `num_turns` 1 plus the user messages the query yielded, with the
    /// keys in CC's order and `EMPTY_USAGE`'s defaults.
    fn a_turn_ends_in_the_result_the_engine_builds_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("result-success");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");

        let emitted = run_scripted_ask(CliConfig::default(), |_| {
            ApiReply::Blocks(vec![
                serde_json::json!({"type": "text", "text": "first"}),
                serde_json::json!({"type": "text", "text": "Done."}),
            ])
        });

        assert_eq!(emitted[0]["subtype"], "init");
        let result = emitted.last().unwrap();
        assert_eq!(
            keys(result),
            [
                "type",
                "subtype",
                "is_error",
                "duration_ms",
                "duration_api_ms",
                "num_turns",
                "result",
                "stop_reason",
                "session_id",
                "total_cost_usd",
                "usage",
                "modelUsage",
                "permission_denials",
                "fast_mode_state",
                "uuid"
            ]
        );
        assert_eq!(
            (
                &result["subtype"],
                &result["is_error"],
                &result["result"],
                &result["num_turns"],
                &result["stop_reason"],
                &result["fast_mode_state"],
            ),
            (
                &serde_json::json!("success"),
                &serde_json::json!(false),
                &serde_json::json!("Done."),
                &serde_json::json!(1),
                &serde_json::json!("end_turn"),
                &serde_json::json!("off"),
            )
        );
        // A JS Number, as `JSON.stringify` writes it: 10 input and 2 output
        // tokens at the default model's tier, CC's `tokensToUSDCost` evaluated
        // under Node and Bun — Sonnet 4.6's `COST_TIER_3_15` externally (also
        // what CC's own `-p` run prints), Opus 4.6's `COST_TIER_5_25` for the
        // internal audience's default.
        let (model, cost) = if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Models,
        ) {
            ("claude-opus-4-6[1m]", "0.00009999999999999999")
        } else {
            ("claude-sonnet-4-6", "0.00006")
        };
        assert_eq!(
            result["modelUsage"]
                .as_object()
                .map(|usage| usage.keys().cloned().collect::<Vec<_>>()),
            Some(vec![model.to_string()])
        );
        assert_eq!(result["total_cost_usd"].to_string(), cost);
        assert_eq!(
            result["usage"],
            serde_json::json!({
                "input_tokens": 10,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
                "output_tokens": 2,
                "server_tool_use": {"web_search_requests": 0, "web_fetch_requests": 0},
                "service_tier": "standard",
                "cache_creation": {"ephemeral_1h_input_tokens": 0, "ephemeral_5m_input_tokens": 0},
                "inference_geo": "",
                "iterations": [],
                "speed": "standard",
            })
        );
    }

    /// CC `QueryEngine.ts:1119-1129`: an API error ends the ask with a
    /// `success` result whose `is_error` is the error message's flag and
    /// whose `result` is its text.
    #[test]
    fn an_api_error_is_a_success_result_with_is_error_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("result-api-error");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");

        let emitted = run_scripted_ask(CliConfig::default(), |_| ApiReply::Status(400));

        let result = emitted.last().unwrap();
        assert_eq!(
            (&result["subtype"], &result["is_error"]),
            (&serde_json::json!("success"), &serde_json::json!(true)),
            "{result}"
        );
        assert!(
            result["result"]
                .as_str()
                .is_some_and(|text| text.starts_with("API Error")),
            "{result}"
        );
    }

    /// CC `QueryEngine.ts:841-873`: the query's `max_turns_reached`
    /// attachment ends the ask with `error_max_turns`, its turn count from
    /// the attachment and `Reached maximum number of turns (N)`.
    #[test]
    fn the_max_turns_attachment_ends_the_ask_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("result-max-turns");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");

        // The text shows the `--max-turns` Number as given; 1.5 caps the
        // same turns as 1.
        for (max_turns, error) in [
            ("1", "Reached maximum number of turns (1)"),
            ("1.5", "Reached maximum number of turns (1.5)"),
        ] {
            let emitted = run_scripted_ask(
                CliConfig {
                    max_turns: Some(max_turns.to_string()),
                    ..CliConfig::default()
                },
                |_| {
                    ApiReply::Blocks(vec![serde_json::json!({
                        "type": "tool_use", "id": "toolu_1", "name": "NoSuchTool", "input": {}
                    })])
                },
            );

            let result = emitted.last().unwrap();
            assert_eq!(keys(result), ERROR_RESULT_KEYS);
            assert_eq!(
                (&result["subtype"], &result["num_turns"], &result["errors"]),
                (
                    &serde_json::json!("error_max_turns"),
                    &serde_json::json!(2),
                    &serde_json::json!([error])
                ),
                "{result}"
            );
        }
    }

    /// The Stop-hook stand-in for CC's structured output enforcement
    /// (`hookHelpers.ts:70-83`, `stopHooks.ts:257-263`): a model that stops
    /// without calling StructuredOutput gets the hook's feedback as a meta
    /// user message — a turn the engine records and sends — and is asked
    /// again. CC asks without bound; the stand-in ends at the retry limit
    /// with `error_max_structured_output_retries`.
    #[test]
    fn structured_output_nudges_end_at_the_retry_limit() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("result-structured-nudges");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // The tool joins the pool only in a non-interactive session.
        let _headless = EnvVarGuard::set("CLAUDE_CODE_NON_INTERACTIVE", "1");
        let _retries = EnvVarGuard::set("MAX_STRUCTURED_OUTPUT_RETRIES", "2");
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();

        let emitted = run_scripted_ask(
            CliConfig {
                json_schema: Some(r#"{"type":"object"}"#.to_string()),
                ..CliConfig::default()
            },
            move |request| {
                if request["stream"] == true {
                    seen.lock().unwrap().push(last_user_text(request));
                }
                ApiReply::Text("No tool.".to_string())
            },
        );

        let feedback = "Stop hook feedback:\nYou MUST call the StructuredOutput tool to complete this request. Call this tool now.";
        assert_eq!(*requests.lock().unwrap(), ["Q", feedback]);
        assert!(
            emitted.iter().any(|message| message["type"] == "user"
                && message.to_string().contains("Stop hook feedback")),
            "the nudge is yielded"
        );
        let result = emitted.last().unwrap();
        assert_eq!(keys(result), ERROR_RESULT_KEYS);
        assert_eq!(
            (&result["subtype"], &result["num_turns"], &result["errors"]),
            (
                &serde_json::json!("error_max_structured_output_retries"),
                &serde_json::json!(2),
                &serde_json::json!(["Failed to provide valid structured output after 2 attempts"])
            ),
            "{result}"
        );
    }

    /// CC `QueryEngine.ts:964-1002`: once the session's cost reaches
    /// `--max-budget-usd`, the ask ends with `error_max_budget_usd` at the
    /// next message. The session has spent before this ask (the port does
    /// not yet add an API reply's cost, `calculateUSDCost` /
    /// `addToTotalSessionCost` at `message_delta`, QE census).
    #[test]
    fn the_budget_ends_the_ask_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("result-budget");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        crate::bootstrap::state::add_to_total_cost_state(
            1.0,
            crate::entrypoints::sdk::core_schemas::ModelUsage::default(),
            "an-earlier-ask",
        );

        let emitted = run_scripted_ask(
            CliConfig {
                max_budget_usd: Some("0.000001".to_string()),
                ..CliConfig::default()
            },
            |_| ApiReply::Text("Done.".to_string()),
        );

        let result = emitted.last().unwrap();
        assert_eq!(keys(result), ERROR_RESULT_KEYS);
        assert_eq!(
            (&result["subtype"], &result["errors"]),
            (
                &serde_json::json!("error_max_budget_usd"),
                &serde_json::json!(["Reached maximum budget ($0.000001)"])
            ),
            "{result}"
        );
    }

    /// CC print resumes with `switchSession` + `resetSessionFilePointer` +
    /// `restoreSessionStateFromLog` + `restoreSessionMetadata`
    /// (`print.ts:5148-5165`): unlike the interactive
    /// `processResumedConversation` it never enters the session's worktree,
    /// so the tools keep running in the launch directory.
    #[test]
    fn headless_resume_stays_out_of_the_session_worktree_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("worktree");
        let worktree = fixture.root.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[
                serde_json::json!({"type":"worktree-state","sessionId":id,"worktreeSession":{
                "originalCwd":fixture.original,"worktreePath":worktree,"worktreeName":"wt",
                "sessionId":id}}),
            ],
        );
        let process_cwd = std::env::current_dir().unwrap();

        let seed = load_headless_resume(
            &CliConfig {
                resume: Some(id.clone()),
                ..CliConfig::default()
            },
            "text",
        );

        assert!(matches!(seed, Ok(Some(_))));
        assert_eq!(crate::bootstrap::state::get_session_id(), id);
        assert_eq!(std::env::current_dir().unwrap(), process_cwd);
        assert_eq!(crate::utils::cwd::get_cwd(), fixture.original);
        assert_eq!(
            crate::bootstrap::state::get_original_cwd(),
            fixture.original
        );
        assert!(crate::utils::worktree::get_current_worktree_session().is_none());
    }

    /// CC `parseSessionIdentifier` routing in print (`print.ts:5025-5100`):
    /// a bare `--resume` (`true`) or a title is an error, a missing UUID is
    /// "No conversation found", a URL that loads nothing starts fresh, and a
    /// `.jsonl` path resumes the leaf's session.
    #[test]
    fn headless_resume_identifier_routes_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("identifier");
        let titled = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &titled,
            &[serde_json::json!({"type":"custom-title","sessionId":titled,"customTitle":"my title"})],
        );
        let resume = |value: &str| {
            load_headless_resume(
                &CliConfig {
                    resume: Some(value.to_string()),
                    ..CliConfig::default()
                },
                "text",
            )
        };

        assert!(resume("").is_err());
        assert!(resume("my title").is_err(), "print does not search titles");
        assert!(resume(&uuid::Uuid::new_v4().to_string()).is_err());
        assert!(matches!(resume("https://example.com/session/x"), Ok(None)));

        let leaf = uuid::Uuid::new_v4().to_string();
        let jsonl = fixture.root.join("elsewhere/transcript.jsonl");
        std::fs::create_dir_all(jsonl.parent().unwrap()).unwrap();
        std::fs::write(
            &jsonl,
            format!(
                "{}\n",
                serde_json::json!({"type":"user","uuid":"jsonl-user","parentUuid":null,
                    "sessionId":leaf,"timestamp":"2026-10-29T02:00:00Z",
                    "message":{"role":"user","content":"from a file"}})
            ),
        )
        .unwrap();
        assert!(matches!(resume(&jsonl.display().to_string()), Ok(Some(_))));
        assert_eq!(crate::bootstrap::state::get_session_id(), leaf);
        assert!(resume(&fixture.root.join("missing.jsonl").display().to_string()).is_err());
    }

    /// CC print `--fork-session` (`print.ts:5148-5165`) keeps the session it
    /// started with (here the custom `--session-id`, switched at setup) and
    /// sets no parent session: there is no `regenerateSessionId`.
    #[test]
    fn headless_fork_keeps_its_own_session_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("fork");
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(&id, &[]);
        let custom = uuid::Uuid::new_v4().to_string();
        let parent = crate::bootstrap::state::get_parent_session_id();

        let seed = load_headless_resume(
            &CliConfig {
                resume: Some(id.clone()),
                fork_session: true,
                session_id: Some(custom.clone()),
                ..CliConfig::default()
            },
            "text",
        );

        assert!(matches!(seed, Ok(Some(_))));
        assert_eq!(crate::bootstrap::state::get_session_id(), custom);
        assert_eq!(crate::bootstrap::state::get_parent_session_id(), parent);
    }

    /// CC has no `--continue`/`--resume` exclusion in print: a `--continue`
    /// that finds nothing falls through to `--resume` (`print.ts:4907-5025`).
    #[test]
    fn headless_continue_falls_through_to_resume_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("fallthrough");
        let leaf = uuid::Uuid::new_v4().to_string();
        let jsonl = fixture.root.join("elsewhere/transcript.jsonl");
        std::fs::create_dir_all(jsonl.parent().unwrap()).unwrap();
        std::fs::write(
            &jsonl,
            format!(
                "{}\n",
                serde_json::json!({"type":"user","uuid":"fallthrough-user","parentUuid":null,
                    "sessionId":leaf,"timestamp":"2026-10-29T02:00:00Z",
                    "message":{"role":"user","content":"from a file"}})
            ),
        )
        .unwrap();
        let config = CliConfig {
            print: true,
            continue_session: true,
            resume: Some(jsonl.display().to_string()),
            ..CliConfig::default()
        };

        assert!(validate_headless_options(&config, "text", "text").is_ok());
        assert!(matches!(load_headless_resume(&config, "text"), Ok(Some(_))));
        assert_eq!(crate::bootstrap::state::get_session_id(), leaf);
    }

    /// CC print applies the resumed agent setting only when neither `--agent`
    /// nor a main-thread agent type (the launch's, `main.tsx:3002`) is set
    /// (`print.ts:707-726`); otherwise the launch agent stays. Applying it
    /// makes the resumed agent the main-thread type (`sessionRestore.ts:230`).
    #[test]
    fn headless_resume_keeps_the_launch_agent_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("agent");
        let agents =
            crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides(
                &crate::utils::cwd::get_cwd(),
            )
            .active_agents
            .iter()
            .map(|agent| agent.agent_type.clone())
            .collect::<Vec<_>>();
        assert!(agents.len() >= 2, "built-in agents: {agents:?}");
        let (session_agent, launch_agent) = (agents[0].clone(), agents[1].clone());
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[serde_json::json!({"type":"agent-setting","sessionId":id,"agentSetting":session_agent})],
        );
        let restored = |agent: Option<&str>, settings_agent: Option<&str>| {
            let config = CliConfig {
                resume: Some(id.clone()),
                agent: agent.map(str::to_string),
                ..CliConfig::default()
            };
            // `print::run`'s launch step before the load.
            crate::main::apply_headless_launch_model(
                &crate::utils::settings::SettingsJson {
                    agent: settings_agent.map(str::to_string),
                    ..Default::default()
                },
                &config,
            );
            let seed = load_headless_resume(&config, "text").unwrap().unwrap();
            (
                seed.processed()
                    .and_then(|processed| processed.restored_agent_def.as_ref())
                    .map(|agent| agent.agent_type.clone()),
                crate::bootstrap::state::get_main_thread_agent_type(),
            )
        };
        let session = Some(session_agent.clone());
        let launch = Some(launch_agent.clone());

        assert_eq!(restored(None, None), (session.clone(), session));
        assert_eq!(
            restored(Some(&launch_agent), None),
            (launch.clone(), launch.clone())
        );
        assert_eq!(
            restored(None, Some(&launch_agent)),
            (launch.clone(), launch.clone())
        );
        assert_eq!(restored(Some("no-such-agent"), None), (None, None));
    }

    /// CC `print.ts:4380-4396`: `--agent` naming an agent the initialize
    /// request defines becomes the main-thread type; without `--agent`, or
    /// when it names neither, the launch's type stays.
    #[tokio::test]
    async fn sdk_initialize_resolves_an_sdk_defined_main_thread_agent_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cases = [
            (Some("sdk-reviewer"), None, Some("sdk-reviewer")),
            (Some("other-agent"), None, None),
            (None, Some("general-purpose"), Some("general-purpose")),
            (None, None, None),
        ];
        for (cli_agent, launch_type, expected) in cases {
            crate::bootstrap::state::set_main_thread_agent_type(launch_type.map(str::to_string));
            crate::bootstrap::state::set_cli_agents_json(None);
            let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
                cli_config: CliConfig {
                    agent: cli_agent.map(str::to_string),
                    ..CliConfig::default()
                },
                schema: None,
                resume_seed: None,
                mcp_state: Some(crate::state::app_state_store::McpState::default()),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: crate::query_engine::headless_commands_for_tests(),
            });
            let mut initialized = false;
            handle_control_request_for_test(
                ControlInput {
                    request_id: "init".to_string(),
                    request: serde_json::json!({
                        "subtype": "initialize",
                        "agents": {"sdk-reviewer": {"description": "Reviews", "prompt": "Review."}}
                    }),
                },
                &mut initialized,
                &mut engine,
                &SdkControlBridge::default(),
            )
            .await;
            assert_eq!(
                crate::bootstrap::state::get_main_thread_agent_type().as_deref(),
                expected,
                "--agent {cli_agent:?}, launch type {launch_type:?}"
            );
        }
    }

    /// CC `restoreSessionStateFromLog` runs for `--fork-session` too
    /// (`print.ts:5157`); the transcript's todos are keyed by the session ID
    /// in effect, which for a fork is the fork's own.
    #[test]
    fn headless_fork_restores_session_state_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("fork-state");
        let id = uuid::Uuid::new_v4().to_string();
        fixture.write_session(
            &id,
            &[
                serde_json::json!({"type":"assistant","uuid":format!("{id}-assistant"),
                "parentUuid":format!("{id}-user"),"sessionId":id,"timestamp":"2026-10-29T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","id":"todo-1",
                    "name":"TodoWrite","input":{"todos":[{"content":"carry over",
                    "status":"pending","activeForm":"Carrying over"}]}}]}}),
                // A tool_use without its result is dropped on deserialization.
                serde_json::json!({"type":"user","uuid":format!("{id}-result"),
                "parentUuid":format!("{id}-assistant"),"sessionId":id,
                "timestamp":"2026-10-29T01:00:02Z","message":{"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"todo-1","content":"ok"}]}}),
            ],
        );
        let custom = uuid::Uuid::new_v4().to_string();

        let seed = load_headless_resume(
            &CliConfig {
                resume: Some(id.clone()),
                fork_session: true,
                session_id: Some(custom.clone()),
                ..CliConfig::default()
            },
            "text",
        )
        .unwrap()
        .unwrap();

        let todos = &seed
            .processed()
            .expect("a fork restores session state")
            .resume_restore_stores
            .todos_by_session;
        assert_eq!(todos.keys().collect::<Vec<_>>(), vec![&custom]);
    }

    /// CC `print.ts:4907-4985`: `--continue` with nothing to continue falls
    /// through to a fresh session (here under the custom `--session-id`);
    /// a found session has its plan slug copied under its own ID first
    /// (`loadConversationForResume`, `conversationRecovery.ts:540-546`).
    #[test]
    fn headless_continue_falls_through_when_empty_and_copies_the_plan_slug() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _plan_lock = crate::utils::plans::test_plan_state_lock();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let root =
            std::env::temp_dir().join(format!("cometix-print-fresh-{}", uuid::Uuid::new_v4()));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let original = root.join("project");
        std::fs::create_dir_all(&original).unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at(&original);
        let previous_session_id = crate::bootstrap::state::get_session_id();
        let previous_project_dir = crate::bootstrap::state::get_session_project_dir();

        let custom = uuid::Uuid::new_v4().to_string();
        let fresh = load_headless_resume(
            &CliConfig {
                continue_session: true,
                session_id: Some(custom.clone()),
                fork_session: true,
                ..CliConfig::default()
            },
            "text",
        );
        let fresh_session_id = crate::bootstrap::state::get_session_id();

        let id = uuid::Uuid::new_v4().to_string();
        let path = crate::utils::session_storage::get_session_file_path(
            &original.display().to_string(),
            &id,
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = serde_json::json!({"type":"user","uuid":"print-plan-user","parentUuid":null,
            "sessionId":id,"cwd":original,"timestamp":"2026-10-29T01:00:00Z","slug":"resumed-plan",
            "message":{"role":"user","content":"continue the plan"}});
        std::fs::write(&path, format!("{row}\n")).unwrap();
        let resumed = load_headless_resume(
            &CliConfig {
                continue_session: true,
                ..CliConfig::default()
            },
            "text",
        );
        let slug = crate::utils::plans::get_plan_slug_cache()
            .read()
            .unwrap()
            .get(&id)
            .cloned();
        crate::utils::plans::clear_plan_slug(Some(&id));
        crate::bootstrap::state::switch_session(previous_session_id, previous_project_dir);
        let _ = std::fs::remove_dir_all(&root);

        assert!(matches!(fresh, Ok(None)), "{:?}", fresh.err());
        assert_eq!(fresh_session_id, custom);
        assert!(matches!(resumed, Ok(Some(_))), "{:?}", resumed.err());
        assert_eq!(slug.as_deref(), Some("resumed-plan"));
    }

    fn split_stream_json(input: &str) -> Vec<String> {
        let mut reader = std::io::Cursor::new(input.as_bytes().to_vec());
        let mut lines = Vec::new();
        while let Some(line) = next_stream_json_line(&mut reader) {
            lines.push(line.expect("fixture is valid UTF-8"));
        }
        lines
    }

    /// Maps to: CC `cli/structuredIO.ts:228-231` — `indexOf('\n')` +
    /// `slice(0, newline)`. The cut is at the newline and nowhere else, so a
    /// CRLF stream keeps its `\r`; `:248-253` then processes an unterminated
    /// tail as one more line.
    ///
    /// Old shape (`BufRead::lines()`): every `\r` here is stripped, so the
    /// CRLF and LF columns collapse into each other. Fails on the first CRLF
    /// assertion — an assertion failure, not a hang.
    #[test]
    fn stream_json_stdin_splits_on_newline_and_keeps_the_carriage_return() {
        // LF: unchanged by the port of the splitter.
        assert_eq!(
            split_stream_json("{\"a\":1}\n\n{\"b\":2}\n"),
            vec![
                "{\"a\":1}".to_string(),
                String::new(),
                "{\"b\":2}".to_string()
            ],
        );
        // CRLF: the blank line is `"\r"`, not `""`, and every other line keeps
        // its `\r` too.
        assert_eq!(
            split_stream_json("{\"a\":1}\r\n\r\n{\"b\":2}\r\n"),
            vec![
                "{\"a\":1}\r".to_string(),
                "\r".to_string(),
                "{\"b\":2}\r".to_string()
            ],
        );
        // A terminated stream has no trailing empty line: CC's `content` is
        // `""` when the loop ends, and `if (content)` is false (`:248`).
        assert_eq!(
            split_stream_json("{\"a\":1}\n"),
            vec!["{\"a\":1}".to_string()]
        );
        assert!(split_stream_json("").is_empty());
        // An unterminated tail IS processed, verbatim (`:248-253`).
        assert_eq!(
            split_stream_json("{\"a\":1}"),
            vec!["{\"a\":1}".to_string()]
        );
        assert_eq!(
            split_stream_json("{\"a\":1}\r"),
            vec!["{\"a\":1}\r".to_string()]
        );
        // A lone `\r` is not a separator on either side — CC splits on `\n`
        // only, so this is ONE line.
        assert_eq!(split_stream_json("a\rb\n"), vec!["a\rb".to_string()]);

        // The replaced shape, kept as executable evidence rather than a
        // claim: `BufRead::lines()` pops a trailing `\r` along with the `\n`,
        // collapsing the CRLF column above onto the LF one. Restoring it
        // makes this test fail outright; it does not hang.
        {
            use std::io::BufRead;
            let stripped = std::io::Cursor::new(b"{\"a\":1}\r\n\r\n{\"b\":2}\r\n".as_slice())
                .lines()
                .map(|line| line.expect("fixture is valid UTF-8"))
                .collect::<Vec<_>>();
            assert_eq!(
                stripped,
                vec![
                    "{\"a\":1}".to_string(),
                    String::new(),
                    "{\"b\":2}".to_string()
                ],
                "std strips the `\\r` CC keeps — that is the whole divergence"
            );
        }
    }

    /// The consequence of the splitter, end to end through `processLine`'s
    /// falsiness short-circuit (CC `:337-339`).
    ///
    /// Old shape: the CRLF blank line arrived as `""` and was skipped, so
    /// #190's `""`-only short-circuit was correct for LF and unreachable for
    /// CRLF. Fails on that shape at the `Fatal` assertion (not a hang).
    #[test]
    fn stream_json_crlf_blank_line_is_fatal_while_lf_blank_line_is_skipped() {
        let lf = split_stream_json("{\"type\":\"keep_alive\"}\n\n");
        assert_eq!(
            parse_stream_json_line(&lf[1], 2).unwrap(),
            StructuredInput::User(UserInput {
                text: String::new(),
                blocks: None,
                uuid: None,
                timestamp: None,
                message: serde_json::Value::Null,
                priority: crate::utils::message_queue_manager::QueuePriority::Next,
            }),
            "`!line` is true only for the empty string, which LF produces"
        );

        let crlf = split_stream_json("{\"type\":\"keep_alive\"}\r\n\r\n");
        assert_eq!(crlf[1], "\r");
        let error = parse_stream_json_line(&crlf[1], 2).unwrap_err();
        assert!(
            matches!(error, StreamInputError::Fatal(_)),
            "`\"\\r\"` is truthy, so CC runs jsonParse on it and the catch \
             exits 1 (`:457-462`); got {error:?}"
        );

        // And the reason the rest of a CRLF stream is unaffected: `\r` is JSON
        // whitespace, so the trailing byte CC's parser has always seen is one
        // `jsonParse` accepts. Pinned so the splitter fix cannot be read as
        // breaking ordinary CRLF input.
        assert_eq!(
            parse_stream_json_line(&crlf[0], 1).unwrap(),
            StructuredInput::KeepAlive
        );
        assert!(matches!(
            parse_stream_json_line(
                "{\"type\":\"control_request\",\"request_id\":\"1\",\"request\":{\"subtype\":\"interrupt\"}}\r",
                1,
            )
            .unwrap(),
            StructuredInput::Control(ControlInput { request_id, .. }, None) if request_id == "1"
        ));
        // Whitespace-only stays fatal on both, as it already was for LF.
        assert!(matches!(
            parse_stream_json_line("   \r", 1).unwrap_err(),
            StreamInputError::Fatal(_)
        ));
    }

    /// CC `print.ts:393-413`: received ids are remembered up to 10,000, the
    /// oldest forgotten first.
    #[test]
    fn received_message_ids_forget_the_oldest_past_the_cap_like_official() {
        let mut received = ReceivedMessageUuids::default();
        for index in 0..=ReceivedMessageUuids::MAX {
            received.track(&format!("id-{index}"));
        }
        assert!(!received.has("id-0"), "the oldest is evicted");
        assert!(received.has("id-1"));
        assert!(received.has(&format!("id-{}", ReceivedMessageUuids::MAX)));
        received.track("id-1");
        assert_eq!(received.order.len(), ReceivedMessageUuids::MAX);
    }

    /// `--disable-slash-commands` empties the launch's own table
    /// (`main.tsx:3691-3699`), but `runHeadlessStreaming` still appends the
    /// connected MCP commands to it (`print.ts:867`).
    #[test]
    fn disabled_slash_commands_still_carry_the_mcp_commands_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("disabled-commands");
        let mut mcp = crate::state::app_state_store::McpState::default();
        mcp.commands
            .push(crate::services::mcp::client::mcp_command_for_test(
                "docs",
                "summarize",
                None,
                &[],
            ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let commands = runtime
            .block_on(headless_launch_commands(
                &CliConfig {
                    disable_slash_commands: true,
                    ..CliConfig::default()
                },
                &mcp,
            ))
            .unwrap();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.name.as_ref())
                .collect::<Vec<_>>(),
            vec!["mcp__docs__summarize"]
        );
    }

    /// CC `print.ts:4063-4097`: a repeated id is a duplicate; a new one is
    /// tracked, and an empty one is none.
    #[test]
    fn a_repeated_user_message_id_is_a_duplicate_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("duplicate-id");
        let mut received = ReceivedMessageUuids::default();
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(duplicate_user_message_uuid(Some(&id), &mut received), None);
        assert_eq!(
            duplicate_user_message_uuid(Some(&id), &mut received),
            Some(DuplicateUserMessage {
                uuid: &id,
                exists_in_session: false
            })
        );
        assert_eq!(duplicate_user_message_uuid(Some(""), &mut received), None);
        assert_eq!(duplicate_user_message_uuid(Some(""), &mut received), None);
        assert_eq!(duplicate_user_message_uuid(None, &mut received), None);
        assert!(!received.has(""));
    }

    /// CC `print.ts:4067-4071`: a duplicate is told apart by where its id
    /// was found — the transcript (`existsInSession`) or only this session.
    #[test]
    fn a_duplicate_tells_whether_the_transcript_holds_it_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = PrintResumeFixture::new("duplicate-in-session");
        let session_id = crate::bootstrap::state::get_session_id();
        fixture.write_session(&session_id, &[]);
        crate::utils::session_storage::clear_session_messages_cache();

        let mut received = ReceivedMessageUuids::default();
        let stored = format!("{session_id}-user");
        let fresh = uuid::Uuid::new_v4().to_string();
        let in_transcript = duplicate_user_message_uuid(Some(&stored), &mut received);
        assert_eq!(
            duplicate_user_message_uuid(Some(&fresh), &mut received),
            None
        );
        let in_session = duplicate_user_message_uuid(Some(&fresh), &mut received);
        crate::utils::session_storage::clear_session_messages_cache();
        assert_eq!(
            in_transcript,
            Some(DuplicateUserMessage {
                uuid: &stored,
                exists_in_session: true
            })
        );
        assert_eq!(
            in_session,
            Some(DuplicateUserMessage {
                uuid: &fresh,
                exists_in_session: false
            })
        );
    }

    /// CC `print.ts:4076-4084` (oracle `histdup`, Node and Bun): a duplicate
    /// is acknowledged with the `message` it was sent with — not a rebuilt
    /// one — keys in CC's order, and no `timestamp` when the line had none.
    #[test]
    fn a_duplicate_is_acknowledged_with_the_message_it_was_sent_with_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let message = serde_json::json!({
            "role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "toolu_h1", "content": "r1"}]
        });
        let ack = duplicate_user_message_ack(&message, "dup-id", None);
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
                "isReplay"
            ]
        );
        assert_eq!(ack["message"], message);
        assert_eq!(ack["uuid"], "dup-id");
        assert_eq!(ack["isReplay"], true);

        let timestamp = serde_json::json!("2026-11-08T05:02:42.067Z");
        let stamped = duplicate_user_message_ack(&message, "dup-id", Some(&timestamp));
        assert_eq!(stamped["timestamp"], timestamp);
        assert_eq!(
            stamped
                .as_object()
                .unwrap()
                .keys()
                .nth(5)
                .map(String::as_str),
            Some("timestamp")
        );
    }

    /// CC `print.ts:4041-4050` echoes an assistant history line as it was
    /// sent (oracle `histasst`: two blocks stay one line under their uuid, a
    /// blank one is echoed too), so the parser keeps the line itself beside
    /// the message it takes in.
    #[test]
    fn a_history_line_keeps_what_was_sent_like_official() {
        for line in [
            serde_json::json!({
                "type": "assistant",
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
                "session_id": "",
                "message": {
                    "id": "msg_hist",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [
                        {"type": "text", "text": "Alpha."},
                        {"type": "text", "text": "Beta."}
                    ],
                    "stop_reason": "end_turn",
                    "stop_sequence": null,
                    "usage": {"input_tokens": 1, "output_tokens": 1}
                },
                "parent_tool_use_id": null
            }),
            serde_json::json!({
                "type": "assistant",
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-ffffffffffff",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "   "}]},
                "parent_tool_use_id": null
            }),
        ] {
            let parsed = parse_stream_json_value(&line, 1).unwrap();
            let StructuredInput::History(Message::Assistant(_), raw) = parsed else {
                panic!("an assistant line is history: {parsed:?}");
            };
            assert_eq!(raw, line);
        }
    }

    /// CC `print.ts:4453-4460`: `initialize` lists the table it was handed —
    /// the launch's headless commands — not a fresh `getCommands`.
    #[tokio::test(flavor = "current_thread")]
    async fn initialize_lists_the_launch_commands_like_official() {
        let launch = crate::query_engine::headless_commands_for_tests();
        let response = initialize_control_response(launch.clone())
            .await
            .expect("response worker");
        let names = response["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|command| command["name"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>();
        assert!(names.contains(&"cost".to_string()));
        assert!(
            !names.contains(&"help".to_string()),
            "local-jsx is not headless"
        );
        assert_eq!(
            names.len(),
            launch
                .iter()
                .filter(|command| command.user_invocable)
                .count()
        );
    }

    /// CC `print.ts:4470-4479`: the initialize response's `account` is
    /// `getAccountInformation()`'s and the provider — the OAuth token's source
    /// for a first-party session holding an environment token, the provider
    /// alone under Bedrock.
    #[tokio::test(flavor = "current_thread")]
    async fn initialize_carries_the_account_information() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _api_key = EnvVarGuard::unset("ANTHROPIC_API_KEY");
        let _auth_token = EnvVarGuard::unset("ANTHROPIC_AUTH_TOKEN");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "env-token");
        let commands = std::sync::Arc::new(Vec::new());
        {
            let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
            let response = initialize_control_response(std::sync::Arc::clone(&commands))
                .await
                .expect("response worker");
            assert_eq!(
                response["account"],
                serde_json::json!({
                    "tokenSource": "CLAUDE_CODE_OAUTH_TOKEN",
                    "apiProvider": "firstParty",
                })
            );
        }
        let _bedrock = EnvVarGuard::set("CLAUDE_CODE_USE_BEDROCK", "1");
        let response = initialize_control_response(commands)
            .await
            .expect("response worker");
        assert_eq!(
            response["account"],
            serde_json::json!({"apiProvider": "bedrock"})
        );
    }

    #[test]
    fn stream_json_input_extracts_sdk_text_blocks() {
        let input = r#"{"type":"user","uuid":"user-1","timestamp":"2026-01-01T00:00:00Z","message":{"content":[{"type":"text","text":"hello"}]}}"#;
        assert!(matches!(
            parse_stream_json_line(input, 1).unwrap(),
            StructuredInput::User(UserInput { text, uuid: Some(uuid), timestamp: Some(_), .. })
                if text == "hello" && uuid == "user-1"
        ));
    }

    /// Maps to: CC `cli/structuredIO.ts:336-339` — `if (!line) return
    /// undefined`. JS falsiness admits the empty string and nothing else, so
    /// the short-circuit is exactly `""`.
    ///
    /// Old shape: `line.trim().is_empty()`, so BOTH cases below returned the
    /// same manufactured empty user turn. Fails (does not hang) on that shape:
    /// the second assertion gets an `Ok` where it expects an `Err`.
    #[test]
    fn stream_json_short_circuits_the_empty_line_only() {
        assert_eq!(
            parse_stream_json_line("", 1).unwrap(),
            StructuredInput::User(UserInput {
                text: String::new(),
                blocks: None,
                uuid: None,
                timestamp: None,
                message: serde_json::Value::Null,
                priority: crate::utils::message_queue_manager::QueuePriority::Next,
            }),
            "`!line` is true for the empty string: CC yields no message, and an \
             empty-text user turn is what both consumers here skip"
        );

        // `"   "` is truthy in JS, so CC runs `jsonParse` on it (`:341`), the
        // SyntaxError reaches the catch, and the catch exits (`:457-462`) —
        // the SDK trust boundary rejects malformed input rather than coercing
        // it (#157). Whitespace-only was the case that used to be coerced.
        let error = parse_stream_json_line("   ", 1).unwrap_err();
        assert!(
            matches!(error, StreamInputError::Fatal(_)),
            "a whitespace-only line must reach the catch, got {error:?}"
        );
        // CC `:459` frames the stderr message with the offending LINE (not its
        // index) and the thrown error; only the thrown error's own wording is
        // Rust's rather than V8's.
        let message = String::from(error);
        assert!(
            message.starts_with("Error parsing streaming input line:    : "),
            "unexpected frame: {message}"
        );

        // The same destiny for any other malformed line — the classification
        // is on `jsonParse` failing, not on the line being blank.
        assert!(matches!(
            parse_stream_json_line("{not json", 1).unwrap_err(),
            StreamInputError::Fatal(_)
        ));
        // A tab is whitespace too, and equally truthy.
        assert!(matches!(
            parse_stream_json_line("\t", 1).unwrap_err(),
            StreamInputError::Fatal(_)
        ));
    }

    /// A well-formed line that this port declines still keeps the
    /// non-terminating destiny it had before: only `jsonParse` failures are
    /// classified `Fatal`. Pins the blast radius of that classification, since
    /// `Fatal` kills the process at the reader-thread call site.
    #[test]
    fn stream_json_rejections_that_are_not_parse_failures_stay_non_fatal() {
        assert!(matches!(
            parse_stream_json_line(r#"{"type":"diagnostic"}"#, 1).unwrap_err(),
            StreamInputError::Reported(_)
        ));
        assert!(matches!(
            parse_stream_json_line(r#"{"type":"user","message":{"content":5}}"#, 1).unwrap_err(),
            StreamInputError::Reported(_)
        ));
    }

    /// CC queues a user line's content as sent (`print.ts:4102-4109`):
    /// blocks of any type, the text being the text blocks'.
    #[test]
    fn stream_json_takes_user_media_blocks_as_sent() {
        let line = r#"{"type":"user","message":{"content":[{"type":"text","text":"hello"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}},{"type":"document","source":{"type":"url","url":"https://e.invalid/a.pdf"}}]}}"#;
        let Ok(StructuredInput::User(user)) = parse_stream_json_line(line, 1) else {
            panic!("expected a user line");
        };
        let sent: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(user.text, "hello");
        assert_eq!(
            user.blocks.as_deref(),
            sent["message"]["content"].as_array().map(Vec::as_slice)
        );
        assert!(!user.is_empty_prompt());

        // An image alone is a prompt; text blocks with no text are not.
        let Ok(StructuredInput::User(image_only)) = parse_stream_json_line(
            r#"{"type":"user","message":{"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}]}}"#,
            1,
        ) else {
            panic!("expected a user line");
        };
        assert!(image_only.text.is_empty() && !image_only.is_empty_prompt());
        let Ok(StructuredInput::User(blank)) = parse_stream_json_line(
            r#"{"type":"user","message":{"content":[{"type":"text","text":""}]}}"#,
            1,
        ) else {
            panic!("expected a user line");
        };
        assert!(blank.is_empty_prompt());
    }

    #[test]
    fn stream_json_parses_typed_control_requests() {
        let parsed = parse_stream_json_line(
            r#"{"type":"control_request","request_id":"1","request":{"subtype":"set_model","model":"sonnet"}}"#,
            1,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            StructuredInput::Control(ControlInput { request_id, request }, None)
                if request_id == "1" && request["subtype"] == "set_model"
        ));
    }

    /// CC `print.ts:2945-2955` sets `options.thinkingConfig` (`null` →
    /// `undefined`, `0` → disabled, `N` → enabled with budget `N`), and
    /// `QueryEngine.ts:278-282` reads it on every submit, falling back to
    /// adaptive or, when `shouldEnableThinkingByDefault()` is false, disabled.
    #[tokio::test]
    async fn set_max_thinking_tokens_replaces_and_clears_like_cc() {
        use crate::utils::thinking::ThinkingConfig;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = EnvVarGuard::unset("MAX_THINKING_TOKENS");
        let engine = |args: &[&str]| {
            QueryEngine::new(crate::query_engine::QueryEngineConfig {
                cli_config: crate::cli::parse_cli_config(
                    &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
                ),
                schema: None,
                resume_seed: None,
                mcp_state: Some(crate::state::app_state_store::McpState::default()),
                output_sink: None,
                can_use_tool: crate::tool::CanUseToolCallback::default(),
                handle_elicitation: crate::tool::HandleElicitationCallback::default(),
                user_specified_model: None,
                commands: crate::query_engine::headless_commands_for_tests(),
            })
        };
        let bridge = SdkControlBridge::default();
        let mut initialized = true;
        let set = |tokens: serde_json::Value| ControlInput {
            request_id: "1".to_string(),
            request: serde_json::json!({
                "subtype": "set_max_thinking_tokens",
                "max_thinking_tokens": tokens,
            }),
        };
        let thinking_on = crate::utils::settings::types::SettingsJson::default();
        let thinking_off = crate::utils::settings::types::SettingsJson {
            always_thinking_enabled: Some(false),
            ..Default::default()
        };

        let mut budget = engine(&["-p", "--max-thinking-tokens", "5000"]);
        let mut seen = vec![budget.initial_thinking_config_for_test(&thinking_on)];
        for tokens in [
            serde_json::json!(8000),
            serde_json::json!(0),
            serde_json::Value::Null,
        ] {
            handle_control_request_for_test(set(tokens), &mut initialized, &mut budget, &bridge)
                .await;
            seen.push(budget.initial_thinking_config_for_test(&thinking_on));
        }
        seen.push(budget.initial_thinking_config_for_test(&thinking_off));

        let mut disabled = engine(&["-p", "--thinking", "disabled"]);
        seen.push(disabled.initial_thinking_config_for_test(&thinking_on));
        handle_control_request_for_test(
            set(serde_json::Value::Null),
            &mut initialized,
            &mut disabled,
            &bridge,
        )
        .await;
        seen.push(disabled.initial_thinking_config_for_test(&thinking_on));

        assert_eq!(
            seen,
            [
                ThinkingConfig::Enabled {
                    budget_tokens: Some(5000)
                },
                ThinkingConfig::Enabled {
                    budget_tokens: Some(8000)
                },
                ThinkingConfig::Disabled,
                ThinkingConfig::Adaptive,
                ThinkingConfig::Disabled,
                ThinkingConfig::Disabled,
                ThinkingConfig::Adaptive,
            ]
        );
    }

    /// CC `print.ts:1052-1082`: a mode change reaches the output as a status
    /// line only for the modes the SDK exposes; an internal mode (`bubble`)
    /// writes nothing.
    #[test]
    fn mode_changes_reach_the_output_for_sdk_modes_like_official() {
        use crate::types::permissions::PermissionMode;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let output: SharedHeadlessOutput =
            std::sync::Arc::new(std::sync::Mutex::new(HeadlessOutput::new("json", true)));
        register_permission_mode_status(&output);
        for mode in [
            PermissionMode::AcceptEdits,
            PermissionMode::Bubble,
            PermissionMode::Plan,
        ] {
            crate::utils::session_state::notify_permission_mode_changed(mode);
        }
        crate::utils::session_state::set_permission_mode_changed_listener(None);

        let messages = output.lock().unwrap().messages.clone();
        assert_eq!(
            messages
                .iter()
                .map(|message| message["permissionMode"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("acceptEdits"), serde_json::json!("plan")]
        );
        assert_eq!(
            keys(&messages[0]),
            [
                "type",
                "subtype",
                "status",
                "permissionMode",
                "uuid",
                "session_id"
            ]
        );
        assert_eq!(messages[0]["subtype"], "status");
        assert_eq!(messages[0]["status"], serde_json::Value::Null);
    }

    /// CC `print.ts:2918-2932` with `handleSetPermissionMode`
    /// (`:4568-4642`): the response goes out before the status line the
    /// store's onChange reports the change with; a bypass the launch did not
    /// make available is an error that leaves the mode while `ultraplan`
    /// still lands; and the next ask's init reports the mode the store holds.
    #[test]
    fn set_permission_mode_answers_then_writes_the_store_like_official() {
        use crate::types::permissions::PermissionMode;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("set-permission-mode");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = events.clone();
        crate::utils::session_state::set_permission_mode_changed_listener(Some(
            std::sync::Arc::new(move |mode| {
                seen.lock().unwrap().push(format!(
                    "status {}",
                    crate::utils::permissions::permission_mode::permission_mode_internal_name(mode)
                ));
            }),
        ));
        let respond = |events: &std::sync::Arc<std::sync::Mutex<Vec<String>>>| {
            let events = events.clone();
            move |outcome: &Result<(), String>| {
                events.lock().unwrap().push(format!("respond {outcome:?}"));
            }
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_api, server) =
            spawn_scripted_messages_api(&runtime, |_| ApiReply::Text("ok".to_string()));
        let (mut engine, emitted) = collecting_engine(CliConfig::default());

        let accepted = runtime.block_on(engine.set_permission_mode(
            Some(PermissionMode::AcceptEdits),
            None,
            respond(&events),
        ));
        let refused = runtime.block_on(engine.set_permission_mode(
            Some(PermissionMode::BypassPermissions),
            Some(true),
            respond(&events),
        ));
        // A managed setting on the host can disable bypass outright, which
        // CC checks first.
        let message =
            if crate::utils::permissions::permission_setup::is_bypass_permissions_mode_disabled() {
                "Cannot set permission mode to bypassPermissions because it is disabled by settings or configuration"
            } else {
                "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions"
            };
        assert_eq!(accepted, Ok(()));
        assert_eq!(refused, Err(message.to_string()));
        assert_eq!(
            *events.lock().unwrap(),
            [
                "respond Ok(())".to_string(),
                "status acceptEdits".to_string(),
                format!("respond Err({message:?})"),
            ]
        );
        let state = engine.app_state_for_test().unwrap();
        assert_eq!(
            state.tool_permission_context.mode,
            PermissionMode::AcceptEdits
        );
        assert_eq!(state.is_ultraplan_mode, Some(true));

        let outcome = runtime.block_on(engine.submit_message("Q".to_string(), None));
        server.abort();
        crate::utils::session_state::set_permission_mode_changed_listener(None);
        outcome.expect("the ask");
        let init = emitted
            .lock()
            .unwrap()
            .iter()
            .find(|value| value["type"] == "system" && value["subtype"] == "init")
            .cloned()
            .unwrap();
        assert_eq!(init["permissionMode"], "acceptEdits");
    }

    /// The `set_permission_mode` control through `handle_control_request`:
    /// the request's mode and `ultraplan` reach the engine's store, `auto`
    /// and `bubble` parse; a mode the port cannot hold is refused while
    /// `ultraplan` still lands (Rust-only); and an `initialize` after it
    /// still brings the SDK's agents to the store the control made
    /// (`print.ts:4378-4382`).
    #[tokio::test]
    async fn set_permission_mode_control_reaches_the_store_like_official() {
        use crate::types::permissions::PermissionMode;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _fixture = PrintResumeFixture::new("set-permission-mode-control");
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let original_agents = crate::bootstrap::state::get_cli_agents_json();
        let (mut engine, _emitted) = collecting_engine(CliConfig::default());
        let bridge = SdkControlBridge::default();
        let mut initialized = false;
        let control = |request| ControlInput {
            request_id: "r".to_string(),
            request,
        };

        handle_control_request_for_test(
            control(serde_json::json!(
                {"subtype": "set_permission_mode", "mode": "plan", "ultraplan": true}
            )),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        let state = engine.app_state_for_test().unwrap();
        assert_eq!(state.tool_permission_context.mode, PermissionMode::Plan);
        assert_eq!(state.is_ultraplan_mode, Some(true));

        handle_control_request_for_test(
            control(serde_json::json!(
                {"subtype": "set_permission_mode", "mode": "bogus", "ultraplan": false}
            )),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        let state = engine.app_state_for_test().unwrap();
        assert_eq!(state.tool_permission_context.mode, PermissionMode::Plan);
        assert_eq!(state.is_ultraplan_mode, Some(false));

        handle_control_request_for_test(
            control(serde_json::json!({"subtype": "set_permission_mode", "mode": "bubble"})),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        let state = engine.app_state_for_test().unwrap();
        assert_eq!(state.tool_permission_context.mode, PermissionMode::Bubble);

        handle_control_request_for_test(
            control(serde_json::json!({
                "subtype": "initialize",
                "agents": {"sdk-probe": {"description": "Probes", "prompt": "Probe."}}
            })),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        let state = engine.app_state_for_test().unwrap();
        crate::bootstrap::state::set_cli_agents_json(original_agents);
        assert!(
            state
                .agent_definitions
                .active_agents
                .iter()
                .any(|agent| agent.agent_type == "sdk-probe"),
            "{:?}",
            state
                .agent_definitions
                .active_agents
                .iter()
                .map(|agent| &agent.agent_type)
                .collect::<Vec<_>>()
        );
    }

    /// CC `main.tsx:3052-3071` then `print.ts:1220`, `:2932-2940` and
    /// `:3700-3752`: the launch model is the override and
    /// `activeUserSpecifiedModel` before any control request; `set_model`
    /// moves both; `apply_flag_settings` moves the override and sets
    /// `activeUserSpecifiedModel` to the resolved model, only on a switch.
    #[tokio::test]
    async fn model_controls_move_the_main_loop_model_like_cc() {
        use crate::utils::model::model::get_main_loop_model;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _model = EnvVarGuard::unset("ANTHROPIC_MODEL");
        let _opus = EnvVarGuard::set("ANTHROPIC_DEFAULT_OPUS_MODEL", "custom-opus");
        let _sonnet = EnvVarGuard::set("ANTHROPIC_DEFAULT_SONNET_MODEL", "custom-sonnet");
        let _haiku = EnvVarGuard::set("ANTHROPIC_DEFAULT_HAIKU_MODEL", "custom-haiku");
        let original_override = crate::bootstrap::state::get_main_loop_model_override();
        let original_flags = crate::utils::settings::get_flag_settings_inline();

        let cli = CliConfig {
            model: Some("haiku".to_string()),
            ..CliConfig::default()
        };
        let user_specified_model = crate::main::apply_headless_launch_model(
            &crate::utils::settings::types::SettingsJson::default(),
            &cli,
        );
        assert_eq!(user_specified_model.as_deref(), Some("haiku"));
        // No submit yet: a control request already sees the launch model.
        assert_eq!(get_main_loop_model(), "custom-haiku");

        let mut engine = QueryEngine::new(crate::query_engine::QueryEngineConfig {
            cli_config: cli,
            schema: None,
            resume_seed: None,
            mcp_state: Some(crate::state::app_state_store::McpState::default()),
            output_sink: None,
            can_use_tool: crate::tool::CanUseToolCallback::default(),
            handle_elicitation: crate::tool::HandleElicitationCallback::default(),
            user_specified_model,
            commands: crate::query_engine::headless_commands_for_tests(),
        });
        assert_eq!(engine.user_specified_model_for_test(), Some("haiku"));
        let bridge = SdkControlBridge::default();
        let mut initialized = true;
        let control = |request| ControlInput {
            request_id: "1".to_string(),
            request,
        };

        handle_control_request_for_test(
            control(serde_json::json!({"subtype": "set_model", "model": "opus"})),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        assert_eq!(engine.user_specified_model_for_test(), Some("opus"));
        assert_eq!(get_main_loop_model(), "custom-opus");

        handle_control_request_for_test(
            control(serde_json::json!({"subtype": "apply_flag_settings", "settings": {"model": "sonnet"}})),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        assert_eq!(get_main_loop_model(), "custom-sonnet");
        assert_eq!(
            engine.user_specified_model_for_test(),
            Some("custom-sonnet")
        );

        // No switch: `activeUserSpecifiedModel` stays.
        engine.set_model("kept".to_string());
        handle_control_request_for_test(
            control(serde_json::json!({"subtype": "apply_flag_settings", "settings": {"model": "sonnet"}})),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        assert_eq!(engine.user_specified_model_for_test(), Some("kept"));

        // `null` clears the override; on a switch the new model is adopted.
        engine.set_model("custom-sonnet".to_string());
        handle_control_request_for_test(
            control(
                serde_json::json!({"subtype": "apply_flag_settings", "settings": {"model": null}}),
            ),
            &mut initialized,
            &mut engine,
            &bridge,
        )
        .await;
        assert_eq!(
            crate::bootstrap::state::get_main_loop_model_override(),
            None
        );
        assert_eq!(
            engine.user_specified_model_for_test(),
            Some(get_main_loop_model().as_str())
        );

        crate::bootstrap::state::set_main_loop_model_override(original_override);
        crate::utils::settings::set_flag_settings_inline(original_flags);
    }

    #[test]
    fn fallback_model_is_compared_as_given_like_cc() {
        // `main.tsx:2099` compares the flags, not what they resolve to.
        let config = |model: &str, fallback: &str| CliConfig {
            model: Some(model.to_string()),
            fallback_model: Some(fallback.to_string()),
            ..CliConfig::default()
        };
        let validate = |config: CliConfig| validate_headless_options(&config, "text", "text");
        assert!(validate(config("sonnet", "sonnet")).is_err());
        assert!(validate(config("sonnet", "claude-sonnet-4-6")).is_ok());
    }

    /// CC `print.ts:4042-4110`: only assistant and system lines are history;
    /// a user line holding a tool result is a prompt like any other, its
    /// blocks queued as sent.
    #[test]
    fn stream_json_parses_a_tool_result_line_as_a_prompt() {
        let block = serde_json::json!({"type": "tool_result", "tool_use_id": "tool-1",
            "content": "done", "is_error": false});
        let parsed = parse_stream_json_line(
            &serde_json::json!({"type": "user",
                "message": {"role": "user", "content": [block.clone()]}})
            .to_string(),
            1,
        )
        .unwrap();
        let StructuredInput::User(user) = parsed else {
            panic!("expected a prompt, got {parsed:?}");
        };
        assert_eq!(user.blocks, Some(vec![block]));
        assert!(!user.is_empty_prompt());
    }

    #[test]
    fn stream_json_parses_assistant_history_with_identity() {
        let parsed = parse_stream_json_line(
            r#"{"type":"assistant","uuid":"assistant-1","message":{"id":"msg_1","role":"assistant","model":"claude-test","content":[{"type":"text","text":"prior"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#,
            1,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            StructuredInput::History(Message::Assistant(assistant), _)
                if assistant.uuid == "assistant-1"
                    && assistant.api_message_id() == Some("msg_1")
                    && assistant.content.iter().any(|content| matches!(
                        content,
                        AssistantContent::Text(text) if text == "prior"
                    ))
        ));
    }

    #[test]
    fn stream_json_parses_keepalive_and_environment_updates() {
        assert_eq!(
            parse_stream_json_line(r#"{"type":"keep_alive"}"#, 1).unwrap(),
            StructuredInput::KeepAlive
        );
        let StructuredInput::EnvironmentUpdate(variables) = parse_stream_json_line(
            r#"{"type":"update_environment_variables","variables":{"1\u0000tail":"malformed","2":"two","SECOND":"2","1":"one","FIRST":"1"}}"#,
            1,
        )
        .unwrap() else {
            panic!("expected environment update");
        };
        assert_eq!(
            variables.keys().map(String::as_str).collect::<Vec<_>>(),
            ["1\0tail", "2", "SECOND", "1", "FIRST"]
        );
    }

    #[test]
    fn stream_json_parses_control_responses_for_pending_sdk_callbacks() {
        let parsed = parse_stream_json_line(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"permission-1","response":{"behavior":"deny","message":"no"}}}"#,
            1,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            StructuredInput::ControlResponse(ControlResponseInput {
                request_id,
                subtype,
                response: Some(response),
                ..
            }, None) if request_id == "permission-1"
                && subtype == "success"
                && response["behavior"] == "deny"
        ));
    }

    /// CC parses `--json-schema` with a bare `jsonParse` (main.tsx:2776): a
    /// JSON syntax error throws, but no shape/schema validation happens at
    /// the CLI boundary — an invalid schema only means a silently absent
    /// StructuredOutput tool at creation time (main.tsx:2781-2801).
    #[test]
    fn schema_parse_only_rejects_json_syntax_errors() {
        assert!(parse_schema(Some("{not json")).is_err());
        assert!(parse_schema(Some("[]")).unwrap().is_some());
        assert!(
            parse_schema(Some(r#"{"type":"object"}"#))
                .unwrap()
                .is_some()
        );
        assert!(parse_schema(None).unwrap().is_none());
    }

    /// Maps to: CC `main.tsx:2098-2106` — `--fallback-model` cannot equal
    /// `--model` as given.
    #[test]
    fn headless_fallback_model_cannot_match_main_model() {
        let config = CliConfig {
            print: true,
            model: Some("claude-sonnet-4-20250514".to_string()),
            fallback_model: Some("claude-sonnet-4-20250514".to_string()),
            ..CliConfig::default()
        };
        assert!(
            validate_headless_options(&config, "json", "text")
                .unwrap_err()
                .contains("same as the main model")
        );

        let config = CliConfig {
            print: true,
            model: Some("claude-sonnet-4-20250514".to_string()),
            fallback_model: Some("claude-opus-4-20250514".to_string()),
            ..CliConfig::default()
        };
        assert!(validate_headless_options(&config, "json", "text").is_ok());
    }

    /// CC `main.tsx:1440-1475`: `--max-turns` is `Number` with no check;
    /// `--max-budget-usd` and `--task-budget` are `Number` with the checks
    /// their argParsers throw on.
    #[test]
    fn headless_limit_validation_matches_official_arg_parsers() {
        let validate = |max_turns: Option<&str>, budget: Option<&str>, task: Option<&str>| {
            let config = CliConfig {
                print: true,
                max_turns: max_turns.map(str::to_string),
                max_budget_usd: budget.map(str::to_string),
                task_budget: task.map(str::to_string),
                ..CliConfig::default()
            };
            validate_headless_options(&config, "json", "text")
        };
        assert!(validate(Some("0"), None, None).is_ok());
        assert!(validate(Some("abc"), None, None).is_ok());
        for budget in ["NaN", "0", "-1"] {
            assert_eq!(
                validate(None, Some(budget), None),
                Err("--max-budget-usd must be a positive number greater than 0".to_string()),
                "{budget:?}"
            );
        }
        for budget in [" 2.5 ", "0x10", "Infinity", "1e-3"] {
            assert!(validate(None, Some(budget), None).is_ok(), "{budget:?}");
        }
        for task in ["1.5", "0", "Infinity", "abc"] {
            assert_eq!(
                validate(None, None, Some(task)),
                Err("--task-budget must be a positive integer".to_string()),
                "{task:?}"
            );
        }
        for task in ["1e3", " 500 ", "2.0"] {
            assert!(validate(None, None, Some(task)).is_ok(), "{task:?}");
        }
    }

    audience_tests!(#[test] fn sdk_model_infos_match_official_model_options);

    /// CC `print.ts:1194-1218` over `getModelOptions()` (logged out): the
    /// default entry is `'default'`; `supportsFastMode` reads the option's own
    /// value, `null` for the default; `supportsAutoMode` follows
    /// `modelSupportsAutoMode` (`betas.ts:160-193`: Opus 4.6 yes, Haiku 4.5
    /// no).
    fn sdk_model_infos_match_official_model_options(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let (_isolated, _lock) = IsolatedModelOptions::locked();
        let internal = crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Models,
        );
        let models = sdk_model_infos();
        let values: Vec<_> = models
            .iter()
            .map(|model| model["value"].as_str().unwrap())
            .collect();
        // `modelOptions.ts:272-288` internal, `:325-341` first-party PAYG.
        let expected: Vec<_> = if internal {
            vec!["default", "opus[1m]", "sonnet", "sonnet[1m]", "haiku"]
        } else {
            vec!["default", "sonnet[1m]", "opus[1m]", "haiku"]
        };
        assert_eq!(values, expected);
        let model = |value: &str| {
            models
                .iter()
                .find(|model| model["value"] == value)
                .unwrap()
                .clone()
        };
        assert_eq!(model("opus[1m]")["supportsFastMode"], true);
        assert_eq!(model("opus[1m]")["supportsAutoMode"], true);
        let haiku = model("haiku");
        assert_eq!(haiku.get("supportsEffort"), None);
        assert_eq!(haiku.get("supportsFastMode"), None);
        assert_eq!(haiku.get("supportsAutoMode"), None);
        // The default resolves to Sonnet 4.6 externally, Opus 4.6 1M internally.
        assert_eq!(model("default").get("supportsFastMode").is_some(), internal);
    }

    #[test]
    fn seed_read_state_requires_client_mtime_to_be_fresh() {
        let root = std::env::temp_dir().join(format!("cometix-seed-read-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("seed.txt");
        std::fs::write(&path, "one\r\ntwo").unwrap();
        let mtime = std::fs::metadata(&path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let seed = read_state_seed_from_control(&serde_json::json!({
            "path": path,
            "mtime": mtime,
        }))
        .unwrap();
        assert_eq!(seed.content.as_deref(), Some("one\ntwo"));
        // `expandPath` only: a path through a symlink keeps the link spelling.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, root.with_extension("link")).unwrap();
            let linked = root.with_extension("link").join("seed.txt");
            let seed_through_link = read_state_seed_from_control(&serde_json::json!({
                "path": linked,
                "mtime": mtime,
            }))
            .unwrap();
            assert_eq!(seed_through_link.path, linked.to_string_lossy());
            let _ = std::fs::remove_file(root.with_extension("link"));
        }
        assert!(
            read_state_seed_from_control(&serde_json::json!({
                "path": seed.path,
                "mtime": 0,
            }))
            .is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `print.ts:2961-2975` spreads `collectContextData`'s result, so each
    /// listed skill's `source` is the command's own string (`bundled`,
    /// `projectSettings`), not `/context`'s display name.
    #[test]
    fn context_usage_lists_each_skill_with_its_command_source() {
        use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = crate::utils::test_env::TempProjectDir::with_files(&[(
            ".claude/skills/mine/SKILL.md",
            "---\ndescription: Mine\n---\nMine",
        )]);
        fn fixture(
            _args: &str,
            _context: &crate::tool::ToolUseContext,
        ) -> anyhow::Result<Vec<crate::types::message::UserContent>> {
            Ok(Vec::new())
        }
        register_bundled_skill(BundledSkillDefinition::new("fixture", "Fixture", fixture));
        crate::commands::clear_commands_cache();

        let response = context_usage_response(&crate::tool::ToolUseContext::default());
        let sources = response["skills"]["skillFrontmatter"]
            .as_array()
            .expect("the skills")
            .iter()
            .map(|skill| {
                (
                    skill["name"].as_str().unwrap().to_string(),
                    skill["source"].as_str().unwrap().to_string(),
                )
            })
            .collect::<Vec<_>>();
        assert!(
            sources.contains(&("fixture".to_string(), "bundled".to_string())),
            "{sources:?}"
        );
        assert!(
            sources.contains(&("mine".to_string(), "projectSettings".to_string())),
            "{sources:?}"
        );
    }
}

#[cfg(test)]
mod sdk_mapper_tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    #[test]
    fn stream_compact_history_matches_official_sdk_mapper_injection() {
        let parsed = parse_stream_json_line(
            r#"{"type":"system","subtype":"compact_boundary","uuid":"compact-uuid","compact_metadata":{"trigger":"manual","pre_tokens":42,"preserved_segment":{"head_uuid":"h","anchor_uuid":"a","tail_uuid":"t"}}}"#,
            1,
        ).unwrap();
        let StructuredInput::History(Message::System(message), _) = parsed else {
            panic!("SDK compact boundaries must enter headless history");
        };
        let metadata = message.compact_metadata().unwrap();
        assert_eq!(metadata.trigger.as_deref(), Some("manual"));
        assert_eq!(metadata.pre_tokens, Some(42));
        assert_eq!(
            metadata.preserved_segment.as_ref().unwrap()["anchorUuid"],
            "a"
        );
        assert_eq!(Message::System(message).uuid(), "compact-uuid");
        assert_eq!(
            parse_stream_json_line(r#"{"type":"system","subtype":"init"}"#, 1).unwrap(),
            StructuredInput::UnmappedSystem(None)
        );
        assert_eq!(
            parse_stream_json_line(r#"{"type":"system","subtype":"init","uuid":"s-1"}"#, 1)
                .unwrap(),
            StructuredInput::UnmappedSystem(Some("s-1".to_string()))
        );
    }

    #[test]
    fn assistant_history_matches_official_fresh_timestamp_and_absent_request_id() {
        let input = serde_json::json!({
            "type":"assistant","uuid":"assistant-replay","timestamp":"2000-01-01T00:00:00Z",
            "request_id":"do-not-restore","error":"do-not-restore",
            "message":{"id":"api-id","model":"test","content":[{"type":"text","text":"prior"}]},
        });
        let Message::Assistant(message) = parse_stream_assistant_history(&input, 1).unwrap() else {
            panic!("must restore an assistant message");
        };
        assert_eq!(message.uuid, "assistant-replay");
        assert_eq!(message.api_message_id(), Some("api-id"));
        assert!(message.identity().unwrap().request_id.is_none());
        assert_ne!(message.timestamp.to_rfc3339(), "2000-01-01T00:00:00+00:00");
    }

    #[test]
    fn sdk_rate_limit_listener_matches_official_status_recovery_dedup_and_cleanup() {
        use crate::services::claude_ai_limits as limits;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        limits::reset_for_test();
        let values = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = values.clone();
        let listener = SdkRateLimitListener::new(std::sync::Arc::new(move |value| {
            captured.lock().unwrap().push(value);
        }));
        limits::extract_quota_status_from_error_with(Some(429), None, true, 1.0);
        limits::extract_quota_status_from_error_with(Some(429), None, true, 1.0);
        limits::extract_quota_status_from_headers_with(
            &std::collections::HashMap::new(),
            false,
            1.0,
        );
        let snapshot = values.lock().unwrap().clone();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0]["type"], "rate_limit_event");
        assert_eq!(snapshot[0]["rate_limit_info"]["status"], "rejected");
        assert_eq!(snapshot[1]["rate_limit_info"]["status"], "allowed");
        assert!(
            snapshot[0]["rate_limit_info"]
                .get("unifiedRateLimitFallbackAvailable")
                .is_none()
        );
        assert_ne!(snapshot[0]["uuid"], snapshot[1]["uuid"]);
        drop(listener);
        limits::extract_quota_status_from_error_with(Some(429), None, true, 1.0);
        assert_eq!(values.lock().unwrap().len(), 2);
        limits::reset_for_test();
    }
    #[test]
    fn sdk_initialize_cold_plugins_keeps_published_current_thread_executor_live() {
        const CHILD: &str = "COMETIX_SDK_CURRENT_THREAD_PLUGIN_CHILD";
        if let Some(root) = crate::utils::process_env::var_os(CHILD) {
            // Isolated test process: do not use initialize_test_process_runtime,
            // whose multithread executor would conceal the production deadlock.
            assert!(crate::utils::process_runtime::process_runtime_handle().is_none());
            let root = std::path::PathBuf::from(root);
            crate::utils::process_env::set("CLAUDE_CONFIG_DIR", root.join("config"));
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
            // The launch loads the command table (cold plugins included) on
            // this executor; `initialize` then lists it.
            // An initialize that stalls its event loop leaves the test to the
            // harness timeout, which ends this child with the parent's group.
            eprintln!("SDK initialize: waiting for the launch commands and the response");
            let response = runtime.block_on(async {
                let commands = headless_launch_commands(
                    &CliConfig::default(),
                    &crate::state::app_state_store::McpState::default(),
                )
                .await
                .expect("launch commands");
                initialize_control_response(commands)
                    .await
                    .expect("response worker")
            });
            assert!(
                response["commands"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|command| command["name"] == "sdk-fixture:probe"),
                "{response}"
            );
            assert!(
                response["agents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|agent| agent["name"] == "sdk-fixture:reviewer"),
                "{response}"
            );
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "sdk-current-thread-plugin-{}",
            uuid::Uuid::new_v4()
        ));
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
            r#"{"name":"sdk-fixture"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("plugin/commands/probe.md"),
            "---\ndescription: Local SDK command fixture\n---\nNever execute",
        )
        .unwrap();
        std::fs::write(
            root.join("plugin/agents/reviewer.md"),
            "---\nname: reviewer\ndescription: Local SDK agent fixture\n---\nNever execute",
        )
        .unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "cli::print::sdk_mapper_tests::sdk_initialize_cold_plugins_keeps_published_current_thread_executor_live", "--nocapture"])
            .env(CHILD, &root)
            .current_dir(&root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .spawn().unwrap();
        // A child whose initialize deadlocks never exits: the harness timeout
        // ends it with this test's process group, its stderr already passed
        // through.
        eprintln!("SDK initialize: waiting for the child run");
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "child must run the exact inline regression"
        );
    }
}
