//! Maps to: CC `commands/ide/ide.tsx`.
//!
//! @cometix offset: the extension is never installed into an editor
//! (`utils/ide.rs#INSTALL_IDE_EXTENSION`), so with no IDE detected the ones
//! that run without it are not looked for (`:391-427`): the selection says
//! that there is none, as CC's does where it cannot install.

use crate::commands::Command;
use crate::components::custom_select::use_select_input::{
    SelectInputOptionMeta, UseSelectInputOptions, use_select_input,
};
use crate::components::custom_select::use_select_state::{UseSelectStateProps, use_select_state};
use crate::components::custom_select::{Select, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::components::ide_auto_connect_dialog::{
    IdeAutoConnectDialog, IdeDisableAutoConnectDialog, should_show_auto_connect_dialog,
    should_show_disable_auto_connect_dialog,
};
use crate::hooks::use_ide_integration::ide_mcp_server_config;
use crate::services::mcp::types::{
    ConnectedMcpServer, McpServerConnection, McpServerConnectionType, ScopedMcpServerConfig,
    Transport,
};
use crate::tool::ToolUseContext;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::ide::{DetectedIdeInfo, is_supported_jetbrains_terminal, is_supported_terminal};
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// CC `dynamicMcpConfig`: the MCP servers by name.
pub type DynamicMcpConfig = indexmap::IndexMap<String, ScopedMcpServerConfig>;

/// Source-shaped local JSX dispatch; [`IdeCommand`] is what CC's `call` does.
pub fn dispatch(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    crate::services::analytics::log_event("tengu_ext_ide_command", serde_json::json!({}));
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command: LocalCommandUi::Ide {
                args: args.to_string(),
            },
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: crate::constants::query_source::QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// CC `onDone(result)`, at the default display.
fn done(result: impl Into<String>) -> LocalCommandUiDone {
    LocalCommandUiDone {
        result: Some(result.into()),
        ..Default::default()
    }
}

/// CC `onDone(result, { display: 'system' })`.
fn system_done(result: &str) -> LocalCommandUiDone {
    LocalCommandUiDone {
        display: Some(CommandResultDisplay::System),
        ..done(result)
    }
}

#[derive(Default, Props)]
pub struct IdeCommandProps<'a> {
    pub args: String,
    /// CC `context.options.dynamicMcpConfig`, as the command was run.
    pub dynamic_mcp_config: DynamicMcpConfig,
    /// CC `context.onChangeDynamicMcpConfig`.
    pub on_change_dynamic_mcp_config: HandlerMut<'a, DynamicMcpConfig>,
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `call` (`:315-444`): the IDEs with the extension are looked for
/// first, with nothing on the screen until they are; then `/ide open` picks
/// one to open the project in, and `/ide` one to connect to.
#[component]
pub fn IdeCommand<'a>(
    props: &mut IdeCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    use crate::utils::string_utils::JsTrim;
    let is_open = props.args.js_trim() == "open";
    let mut detected = hooks.use_state(|| Option::<Vec<DetectedIdeInfo>>::None);
    hooks.use_future(async move {
        let search =
            crate::utils::process_runtime::run_to_end(crate::utils::ide::detect_ides(true));
        detected.set(Some(search.await.unwrap_or_default()));
    });
    // What the screens hand to this body, which holds the command's own
    // callbacks: an answer, and a changed config ahead of it.
    let mut pending_config = hooks.use_state(|| Option::<DynamicMcpConfig>::None);
    let mut pending_done = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    let dynamic_mcp_config = hooks.use_const(|| props.dynamic_mcp_config.clone());

    let config = pending_config.read().clone();
    if let Some(config) = config {
        pending_config.set(None);
        (props.on_change_dynamic_mcp_config)(config);
    }
    let answer = pending_done.read().clone();
    if let Some(answer) = answer {
        pending_done.set(None);
        (props.on_done)(answer);
    }

    let ides = detected.read().clone();
    let Some(ides) = ides else {
        return element!(View).into_any();
    };
    // @cometix offset: the extension is not installed into the editor.
    // `:390-427`: "If no IDEs with extensions detected, check for running IDEs
    // and offer to install".
    if crate::utils::ide::INSTALL_IDE_EXTENSION
        && !is_open
        && ides.is_empty()
        && !is_supported_terminal()
    {
        match crate::utils::ide::detect_running_ides().len() {
            0 => {}
            1 => return element!(InstallOnMount).into_any(),
            _ => return element!(RunningIdeSelector).into_any(),
        }
    }
    let (available, unavailable): (Vec<_>, Vec<_>) = ides.into_iter().partition(|ide| ide.is_valid);
    if is_open {
        element! {
            IdeOpenSelection(
                available_ides: available,
                on_done: move |answer| pending_done.set(Some(answer)),
            )
        }
        .into_any()
    } else {
        element! {
            IdeCommandFlow(
                current_ide: find_current_ide(&available, &dynamic_mcp_config),
                available_ides: available,
                unavailable_ides: unavailable,
                dynamic_mcp_config: dynamic_mcp_config.clone(),
                on_change_dynamic_mcp_config: move |config| pending_config.set(Some(config)),
                on_done: move |answer| pending_done.set(Some(answer)),
            )
        }
        .into_any()
    }
}

/// CC `RunningIDESelector` (`:254-300`), which asks what editor to install the
/// extension into, left out ([`crate::utils::ide::INSTALL_IDE_EXTENSION`]).
#[component]
fn RunningIdeSelector() -> impl Into<AnyElement<'static>> {
    element!(View)
}

/// CC `InstallOnMount` (`:302-313`), which installs it into the only one
/// running, left out ([`crate::utils::ide::INSTALL_IDE_EXTENSION`]).
#[component]
fn InstallOnMount() -> impl Into<AnyElement<'static>> {
    element!(View)
}

/// Maps to: CC `findCurrentIDE` (`:179-196`).
fn find_current_ide(
    available_ides: &[DetectedIdeInfo],
    dynamic_mcp_config: &DynamicMcpConfig,
) -> Option<DetectedIdeInfo> {
    let current = dynamic_mcp_config
        .get("ide")
        .filter(|config| matches!(config.transport, Transport::SseIde | Transport::WsIde))?;
    available_ides
        .iter()
        .find(|ide| current.url.as_ref() == Some(&ide.url))
        .cloned()
}

/// `ide.port.toString()`, the Select's value of an IDE.
fn port_value(ide: &DetectedIdeInfo) -> String {
    crate::utils::zod::javascript_number_to_string(ide.port)
}

/// `availableIDEs.find(ide => ide.port === parseInt(value))`.
fn find_ide(available_ides: &[DetectedIdeInfo], value: &str) -> Option<DetectedIdeInfo> {
    let port = crate::utils::string_utils::js_parse_int(value, None);
    available_ides.iter().find(|ide| ide.port == port).cloned()
}

/// CC `IDE_CONNECTION_TIMEOUT_MS` (`:446-447`): "slightly longer than the 30s MCP
/// connection timeout".
const IDE_CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(35_000);

#[derive(Default, Props)]
struct IdeCommandFlowProps<'a> {
    available_ides: Vec<DetectedIdeInfo>,
    unavailable_ides: Vec<DetectedIdeInfo>,
    current_ide: Option<DetectedIdeInfo>,
    dynamic_mcp_config: DynamicMcpConfig,
    on_change_dynamic_mcp_config: HandlerMut<'a, DynamicMcpConfig>,
    on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `IDECommandFlow` (`:463-580`): connects to the IDE picked and
/// waits for what comes of it, or disconnects.
///
/// CC tells the state from before the change by skipping the watching
/// effect's first run. Here the record has to have the config of the IDE
/// picked: any other is replaced, as its config changed. That also holds when
/// it is the one already connected, whose record comes back unchanged.
#[component]
fn IdeCommandFlow<'a>(
    props: &mut IdeCommandFlowProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let app_store = crate::state::app_state::use_set_app_state(&mut hooks);
    let ide_client = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state
            .mcp
            .clients
            .iter()
            .find(|client| client.name() == "ide")
            .cloned()
    });
    let mut connecting = hooks.use_state(|| Option::<DetectedIdeInfo>::None);
    // `Some(None)` is CC's `onSelect(undefined)`.
    let mut selected = hooks.use_state(|| Option::<Option<DetectedIdeInfo>>::None);
    let mut closed = hooks.use_state(|| false);
    let mut timed_out = hooks.use_state(|| false);
    let mut answered = hooks.use_state(|| false);

    let selection = selected.read().clone();
    if let Some(selection) = selection {
        selected.set(None);
        let mut config = props.dynamic_mcp_config.clone();
        if props.current_ide.is_some() {
            config.shift_remove("ide");
        }
        match selection {
            Some(ide) => {
                config.insert("ide".to_string(), ide_mcp_server_config(ide.clone()));
                connecting.set(Some(ide));
                (props.on_change_dynamic_mcp_config)(config);
            }
            None => {
                if props.current_ide.is_some()
                    && let Some(client) = ide_client
                        .as_ref()
                        .and_then(McpServerConnection::as_connected)
                {
                    disconnect_ide(&app_store, client);
                }
                (props.on_change_dynamic_mcp_config)(config);
                (props.on_done)(done(match &props.current_ide {
                    Some(ide) => format!("Disconnected from {}.", ide.name),
                    None => "No IDE selected.".to_string(),
                }));
            }
        }
    }
    if closed.get() {
        closed.set(false);
        (props.on_done)(system_done("IDE selection cancelled"));
    }

    let ide = connecting.read().clone();
    let Some(ide) = ide else {
        return element! {
            IdeScreen(
                available_ides: props.available_ides.clone(),
                unavailable_ides: props.unavailable_ides.clone(),
                selected_ide: props.current_ide.clone(),
                on_close: move |_| closed.set(true),
                on_select: move |ide| selected.set(Some(ide)),
            )
        }
        .into_any();
    };
    let config = ide_mcp_server_config(ide.clone());
    let outcome = ide_client
        .filter(|client| *client.config() == config)
        .and_then(|client| match client.connection_type() {
            McpServerConnectionType::Connected => Some(format!("Connected to {}.", ide.name)),
            McpServerConnectionType::Failed => Some(format!("Failed to connect to {}.", ide.name)),
            _ => None,
        })
        .or_else(|| {
            timed_out
                .get()
                .then(|| format!("Connection to {} timed out.", ide.name))
        });
    if let Some(outcome) = outcome.filter(|_| !answered.get()) {
        answered.set(true);
        (props.on_done)(done(outcome));
    }
    element! {
        ConnectingToIde(name: ide.name, on_timeout: move |_| timed_out.set(true))
    }
    .into_any()
}

/// CC `handleSelectIDE` with no IDE, for the connected one (`:516-543`):
/// "Close the MCP transport and remove the client from state", with "onclose"
/// taken off first "to prevent auto-reconnection".
fn disconnect_ide(app_store: &crate::state::store::AppStore, client: &ConnectedMcpServer) {
    client.client.clear_onclose();
    // It runs on whether or not it is waited for.
    drop(crate::services::mcp::client::clear_server_cache(
        "ide",
        Some(&client.config),
    ));
    app_store.replace_with(|state| {
        let mcp = std::sync::Arc::make_mut(&mut state.mcp);
        mcp.clients.retain(|client| client.name() != "ide");
        mcp.tools
            .retain(|tool| !tool.name.starts_with("mcp__ide__"));
        mcp.commands
            .retain(|command| !command.name.starts_with("mcp__ide__"));
    });
}

#[derive(Default, Props)]
struct ConnectingToIdeProps<'a> {
    name: String,
    on_timeout: HandlerMut<'a, ()>,
}

/// CC `:567-569`, and the timer of `:495-504`, which runs while this shows.
#[component]
fn ConnectingToIde<'a>(
    props: &mut ConnectingToIdeProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut elapsed = hooks.use_state(|| false);
    hooks.use_future(async move {
        futures_timer::Delay::new(IDE_CONNECTION_TIMEOUT).await;
        elapsed.set(true);
    });
    if elapsed.get() {
        elapsed.set(false);
        (props.on_timeout)(());
    }
    element! {
        Text(content: format!("Connecting to {}…", props.name), color: theme.inactive)
    }
}

#[derive(Default, Props)]
struct IdeScreenProps<'a> {
    available_ides: Vec<DetectedIdeInfo>,
    unavailable_ides: Vec<DetectedIdeInfo>,
    selected_ide: Option<DetectedIdeInfo>,
    on_close: HandlerMut<'a, ()>,
    on_select: HandlerMut<'a, Option<DetectedIdeInfo>>,
}

/// Which screen `IDEScreen` shows (`showAutoConnectDialog`,
/// `showDisableAutoConnectDialog`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum IdeScreenView {
    Selection,
    AutoConnect,
    DisableAutoConnect,
}

/// Maps to: CC `IDEScreen` (`:43-177`). Before the first pick is made it asks
/// whether to connect by itself from now on, and before a disconnection
/// whether to stop doing so. Esc on the first question asks it again, as in
/// CC: it was not answered, so it is still due.
#[component]
fn IdeScreen<'a>(
    props: &mut IdeScreenProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let initial_value = props
        .selected_ide
        .as_ref()
        .map_or_else(|| "None".to_string(), port_value);
    let mut selected_value = hooks.use_state(|| initial_value);
    let mut view = hooks.use_state(|| IdeScreenView::Selection);
    let mut handled = hooks.use_state(|| Option::<String>::None);
    let mut disconnected = hooks.use_state(|| false);
    let mut closed = hooks.use_state(|| false);

    let value = handled.read().clone();
    if let Some(value) = value {
        handled.set(None);
        let is_none = value == "None";
        if !is_none && should_show_auto_connect_dialog() {
            view.set(IdeScreenView::AutoConnect);
        } else if is_none && should_show_disable_auto_connect_dialog() {
            view.set(IdeScreenView::DisableAutoConnect);
        } else {
            (props.on_select)(find_ide(&props.available_ides, &value));
        }
    }
    if disconnected.get() {
        disconnected.set(false);
        (props.on_select)(None);
    }
    if closed.get() {
        closed.set(false);
        (props.on_close)(());
    }

    match view.get() {
        IdeScreenView::AutoConnect => {
            return element! {
                IdeAutoConnectDialog(
                    on_complete: move |_| {
                        let value = selected_value.read().clone();
                        handled.set(Some(value));
                    },
                )
            }
            .into_any();
        }
        // "Always disconnect when user selects "None", regardless of their
        // choice about disabling auto-connect".
        IdeScreenView::DisableAutoConnect => {
            return element! {
                IdeDisableAutoConnectDialog(on_complete: move |_| disconnected.set(true))
            }
            .into_any();
        }
        IdeScreenView::Selection => {}
    }

    let available = &props.available_ides;
    let options = available
        .iter()
        .map(|ide| {
            let has_multiple_instances = available
                .iter()
                .filter(|other| other.name == ide.name)
                .count()
                > 1;
            SelectOptionData {
                label: ide.name.clone(),
                value: port_value(ide),
                description: (has_multiple_instances && !ide.workspace_folders.is_empty())
                    .then(|| format_workspace_folders(&ide.workspace_folders, 100)),
                ..Default::default()
            }
        })
        .chain(std::iter::once(SelectOptionData {
            label: "None".to_string(),
            value: "None".to_string(),
            ..Default::default()
        }))
        .collect::<Vec<_>>();
    let has_available = !available.is_empty();
    let has_vscode = available
        .iter()
        .any(|ide| ide.name == "VS Code" || ide.name == "Visual Studio Code");
    let unavailable = props
        .unavailable_ides
        .iter()
        .map(|ide| {
            format!(
                "• {}: {}",
                ide.name,
                format_workspace_folders(&ide.workspace_folders, 100)
            )
        })
        .collect::<Vec<_>>();
    element! {
        Dialog(
            title: "Select IDE".to_string(),
            subtitle: Some("Connect to an IDE for integrated development features.".to_string()),
            color: Some(theme.ide),
            on_cancel: move |_| closed.set(true),
        ) {
            View(flex_direction: FlexDirection::Column) {
                #((!has_available).then(|| element! {
                    Text(
                        content: if is_supported_jetbrains_terminal() {
                            "No available IDEs detected. Please install the plugin and restart your IDE:\nhttps://docs.claude.com/s/claude-code-jetbrains"
                        } else {
                            "No available IDEs detected. Make sure your IDE has the Claude Code extension or plugin installed and is running."
                        },
                        color: theme.inactive,
                    )
                }))
                #(has_available.then(|| element! {
                    IdeSelect(
                        options: options,
                        default_value: selected_value.read().clone(),
                        on_change: move |value: String| {
                            selected_value.set(value.clone());
                            handled.set(Some(value));
                        },
                    )
                }))
                #(has_vscode.then(|| element! {
                    View(margin_top: 1u32) {
                        Text(
                            content: "Note: Only one Claude Code instance can be connected to VS Code at a time.",
                            color: theme.warning,
                        )
                    }
                }))
                #((has_available && !is_supported_terminal()).then(|| element! {
                    View(margin_top: 1u32) {
                        Text(
                            content: "Tip: You can enable auto-connect to IDE in /config or with the --ide flag",
                            color: theme.inactive,
                        )
                    }
                }))
                #((!unavailable.is_empty()).then(|| element! {
                    View(margin_top: 1u32, flex_direction: FlexDirection::Column) {
                        Text(
                            content: format!(
                                "Found {} other running IDE(s). However, their workspace/project directories do not match the current cwd.",
                                unavailable.len(),
                            ),
                            color: theme.inactive,
                        )
                        View(margin_top: 1u32, flex_direction: FlexDirection::Column) {
                            #(unavailable.into_iter().map(|line| element! {
                                View(padding_left: 3u32) {
                                    Text(content: line, color: theme.inactive)
                                }
                            }))
                        }
                    }
                }))
            }
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct IdeOpenSelectionProps<'a> {
    available_ides: Vec<DetectedIdeInfo>,
    on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `/ide open` (`:330-386`) and `IDEOpenSelection` (`:207-252`):
/// the IDE to open the project in, or the worktree this session is in. Its
/// cancel is answered by the caller's text, not its own (`:381-383`).
#[component]
fn IdeOpenSelection<'a>(
    props: &mut IdeOpenSelectionProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut chosen = hooks.use_state(|| Option::<String>::None);
    let mut cancelled = hooks.use_state(|| false);
    let mut opened = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    let open_project = hooks.use_async_handler(move |ide: DetectedIdeInfo| async move {
        opened.set(Some(open_project_in_ide(&ide).await));
    });
    let mut answered = hooks.use_state(|| false);

    if props.available_ides.is_empty() {
        if !answered.get() {
            answered.set(true);
            (props.on_done)(done("No IDEs with Claude Code extension detected."));
        }
        return element!(View).into_any();
    }

    let value = chosen.read().clone();
    if let Some(value) = value {
        chosen.set(None);
        match find_ide(&props.available_ides, &value) {
            // The selection stays as it is meanwhile, and may be made again.
            Some(ide) => open_project(ide),
            None => (props.on_done)(done("No IDE selected.")),
        }
    }
    let answer = opened.read().clone();
    if let Some(answer) = answer {
        opened.set(None);
        (props.on_done)(answer);
    }
    if cancelled.get() {
        cancelled.set(false);
        (props.on_done)(system_done("Exited without opening IDE"));
    }

    let options = props
        .available_ides
        .iter()
        .map(|ide| SelectOptionData {
            label: ide.name.clone(),
            value: port_value(ide),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let default_value = options
        .first()
        .map(|option| option.value.clone())
        .unwrap_or_default();
    element! {
        Dialog(
            title: "Select an IDE to open the project".to_string(),
            color: Some(theme.ide),
            on_cancel: move |_| cancelled.set(true),
        ) {
            IdeSelect(
                options: options,
                default_value: default_value,
                on_change: move |value: String| chosen.set(Some(value)),
            )
        }
    }
    .into_any()
}

/// Maps to: CC `onSelectIDE` (`:347-380`). `code` opens it for the names CC
/// looks for, whichever of them it is; "VS Code" is not one, so it is left to
/// the user like any other.
async fn open_project_in_ide(ide: &DetectedIdeInfo) -> LocalCommandUiDone {
    let worktree = crate::utils::worktree::get_current_worktree_session();
    let what = if worktree.is_some() {
        "worktree"
    } else {
        "project"
    };
    let target_path = worktree.map_or_else(
        || crate::utils::cwd::get_cwd().display().to_string(),
        |worktree| worktree.worktree_path,
    );
    let cwd = crate::utils::cwd::get_cwd();
    let bold_name = chalk::Chalk::new().bold().apply(&ide.name);
    let name = ide.name.to_lowercase();
    if !["vscode", "cursor", "windsurf"]
        .iter()
        .any(|known| name.contains(known))
    {
        return done(format!(
            "Please open the {what} manually in {bold_name}: {target_path}"
        ));
    }
    let result = crate::utils::process_runtime::run_to_end(
        crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
            "code",
            &[&target_path],
            crate::utils::exec_file_no_throw::ExecFileWithCwdOptions {
                cwd: Some(&cwd),
                ..Default::default()
            },
        ),
    )
    .await;
    done(if result.is_ok_and(|result| result.code == 0) {
        format!("Opened {what} in {bold_name}")
    } else {
        format!(
            "Failed to open in {}. Try opening manually: {target_path}",
            ide.name
        )
    })
}

#[derive(Default, Props)]
struct IdeSelectProps<'a> {
    options: Vec<SelectOptionData>,
    /// CC `defaultValue` and `defaultFocusValue`, the same here.
    default_value: String,
    on_change: HandlerMut<'a, String>,
}

/// L1 (inline Select state carrier, PORTING.md): the dialogs' `<Select>`, with
/// no `onCancel` of its own.
#[component]
fn IdeSelect<'a>(
    props: &mut IdeSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = props.options.clone();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: Some(props.default_value.clone()),
            focus_value: Some(props.default_value.clone()),
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
    }
}

/// Maps to: CC `formatWorkspaceFolders` (`:588-630`): the first two folders,
/// without the current directory in front, and the end of one that does not
/// fit. Lengths are JS's, in UTF-16 units.
pub fn format_workspace_folders(folders: &[String], max_length: usize) -> String {
    use unicode_normalization::UnicodeNormalization as _;
    if folders.is_empty() {
        return String::new();
    }
    let folders_to_show = &folders[..folders.len().min(2)];
    let has_more = folders.len() > 2;
    // Account for ", …" if there are more folders, and for ", " between paths.
    let ellipsis_overhead = if has_more { 3 } else { 0 };
    let separator_overhead = (folders_to_show.len() - 1) * 2;
    let available_length = max_length.saturating_sub(separator_overhead + ellipsis_overhead);
    let max_length_per_path = available_length / folders_to_show.len();

    let cwd = crate::utils::cwd::get_cwd();
    let cwd_prefix = format!(
        "{}{}",
        cwd.to_string_lossy().nfc().collect::<String>(),
        std::path::MAIN_SEPARATOR
    );
    let mut result = folders_to_show
        .iter()
        .map(|folder| {
            let nfc = folder.nfc().collect::<String>();
            let folder = nfc
                .strip_prefix(&cwd_prefix)
                .map_or_else(|| folder.clone(), str::to_string);
            let units = folder.encode_utf16().collect::<Vec<_>>();
            if units.len() <= max_length_per_path {
                return folder;
            }
            let start = units.len() - max_length_per_path.saturating_sub(1);
            format!("…{}", String::from_utf16_lossy(&units[start..]))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if has_more {
        result.push_str(", …");
    }
    result
}
