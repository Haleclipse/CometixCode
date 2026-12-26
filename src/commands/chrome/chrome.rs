//! Maps to: CC `commands/chrome/chrome.tsx`: the `/chrome` menu, which shows
//! whether Claude in Chrome is connected and the extension installed, opens
//! the extension's pages, and toggles whether Claude in Chrome is enabled by
//! default.

use std::collections::BTreeMap;

use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::use_select_input::{
    SelectInputOptionMeta, UseSelectInputOptions, use_select_input,
};
use crate::components::custom_select::use_select_state::{UseSelectStateProps, use_select_state};
use crate::components::custom_select::{Select, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::types::command::LocalCommandUiDone;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::claude_in_chrome::common::CLAUDE_IN_CHROME_MCP_SERVER_NAME;
use crate::utils::claude_in_chrome::setup::is_chrome_extension_installed;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

const CHROME_EXTENSION_URL: &str = "https://claude.ai/chrome";
const CHROME_PERMISSIONS_URL: &str = "https://clau.de/chrome/permissions";
const CHROME_RECONNECT_URL: &str = "https://clau.de/chrome/reconnect";

/// Maps to: CC `chrome.tsx:24-28` `MenuAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    InstallExtension,
    Reconnect,
    ManagePermissions,
    ToggleDefault,
}

impl MenuAction {
    fn value(self) -> &'static str {
        match self {
            Self::InstallExtension => "install-extension",
            Self::Reconnect => "reconnect",
            Self::ManagePermissions => "manage-permissions",
            Self::ToggleDefault => "toggle-default",
        }
    }

    fn from_value(value: &str) -> Option<Self> {
        [
            Self::InstallExtension,
            Self::Reconnect,
            Self::ManagePermissions,
            Self::ToggleDefault,
        ]
        .into_iter()
        .find(|action| action.value() == value)
    }
}

/// `isChromeExtensionInstalled()`, its directory reads off the render thread
/// (they block, `is_chrome_extension_installed`). The paths are taken when
/// this is called, as the async function takes them before its first
/// `await`. The error is the rejection's text.
fn check_chrome_extension_installed()
-> impl std::future::Future<Output = Result<bool, String>> + Send + 'static {
    let check = is_chrome_extension_installed();
    async move {
        match tokio::task::spawn_blocking(check).await {
            Ok(Ok(installed)) => Ok(installed),
            Ok(Err(error)) => Err(error.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[derive(Default, Props)]
pub struct ChromeCommandProps<'a> {
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
    /// CC's rejected `call`: `processSlashCommand.tsx:844-857` logs the
    /// error and clears the local JSX, with no message.
    pub on_error: HandlerMut<'a, ()>,
}

/// Maps to: CC `call` (`chrome.tsx:223-240`): the extension is looked for
/// first, with nothing on the screen until it is, then the menu opens with
/// the config, subscription and WSL read then. A check that fails is logged
/// and closes the panel.
#[component]
pub fn ChromeCommand<'a>(
    props: &mut ChromeCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'a>> {
    let mut menu_props = hooks.use_state(|| Option::<ClaudeInChromeMenuInputs>::None);
    let mut failed = hooks.use_state(|| false);
    hooks.use_future(async move {
        let checked =
            crate::utils::process_runtime::run_to_end(check_chrome_extension_installed()).await;
        let is_extension_installed = match checked {
            Ok(Ok(installed)) => installed,
            Ok(Err(message)) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(message));
                failed.set(true);
                return;
            }
            Err(error) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
                failed.set(true);
                return;
            }
        };
        let config = crate::utils::config::load_global_config();
        menu_props.set(Some(ClaudeInChromeMenuInputs {
            is_extension_installed,
            config_enabled: config.claude_in_chrome_default_enabled,
            is_claude_ai_subscriber: crate::utils::auth::is_claude_ai_subscriber(),
            is_wsl: crate::utils::env::is_wsl_environment(),
        }));
    });

    if failed.get() {
        failed.set(false);
        (props.on_error)(());
    }

    // What the menu hands to this body, which holds the command's `onDone`.
    let mut pending_done = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    let answer = pending_done.read().clone();
    if let Some(answer) = answer {
        pending_done.set(None);
        (props.on_done)(answer);
    }

    let inputs = *menu_props.read();
    let Some(inputs) = inputs else {
        return element!(View).into_any();
    };
    element! {
        ClaudeInChromeMenu(
            is_extension_installed: inputs.is_extension_installed,
            config_enabled: inputs.config_enabled,
            is_claude_ai_subscriber: inputs.is_claude_ai_subscriber,
            is_wsl: inputs.is_wsl,
            on_done: move |answer| pending_done.set(Some(answer)),
        )
    }
    .into_any()
}

/// What `call` reads before the menu opens (CC `:226-229`).
#[derive(Clone, Copy)]
struct ClaudeInChromeMenuInputs {
    is_extension_installed: bool,
    config_enabled: Option<bool>,
    is_claude_ai_subscriber: bool,
    is_wsl: bool,
}

/// Maps to: CC `chrome.tsx:30-36` `Props`.
#[derive(Default, Props)]
struct ClaudeInChromeMenuProps<'a> {
    on_done: HandlerMut<'a, LocalCommandUiDone>,
    is_extension_installed: bool,
    config_enabled: Option<bool>,
    is_claude_ai_subscriber: bool,
    is_wsl: bool,
}

/// Maps to: CC `chrome.tsx:38-221` `ClaudeInChromeMenu`.
#[component]
fn ClaudeInChromeMenu<'a>(
    props: &mut ClaudeInChromeMenuProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'a>> {
    let theme = *hooks.use_context::<Theme>();
    // CC `:45` and `:55-58`: whether the Chrome server's record is connected,
    // `None` without one.
    let chrome_client_connected = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state
            .mcp
            .clients
            .iter()
            .find(|client| client.name() == CLAUDE_IN_CHROME_MCP_SERVER_NAME)
            .map(|client| {
                client.connection_type()
                    == crate::services::mcp::types::McpServerConnectionType::Connected
            })
    });
    let mut select_key = hooks.use_state(|| 0u64);
    let config_enabled = props.config_enabled;
    let mut enabled_by_default = hooks.use_state(move || config_enabled.unwrap_or(false));
    let mut show_install_hint = hooks.use_state(|| false);
    let installed = props.is_extension_installed;
    let mut is_extension_installed = hooks.use_state(move || installed);
    let mut cancelled = hooks.use_state(|| false);

    // CC `:77-82`: the reconnect's check, which lands after the menu has
    // rendered.
    let reconnect_checks =
        hooks.use_const(|| std::sync::Arc::new(async_channel::unbounded::<bool>()));
    let reconnect_results = reconnect_checks.1.clone();
    hooks.use_future(async move {
        while let Ok(installed) = reconnect_results.recv().await {
            is_extension_installed.set(installed);
            if installed {
                show_install_hint.set(false);
            }
        }
    });

    // The audience label `is_running_on_homespace` reads too.
    let is_homespace = has_internal_capability(InternalCapability::ManagedConfiguration)
        && crate::utils::env_utils::is_running_on_homespace();

    let is_connected = chrome_client_connected == Some(true);

    // CC `:60-66` `openUrl`.
    let open_url = move |url: &'static str| {
        if is_homespace {
            drop(crate::utils::process_runtime::run_to_end(async move {
                let _ = crate::utils::browser::open_browser(url).await;
            }));
        } else {
            drop(crate::utils::process_runtime::run_to_end(async move {
                let _ = crate::utils::claude_in_chrome::common::open_in_chrome(url).await;
            }));
        }
    };

    // CC `:68-99` `handleAction`.
    let mut handle_action = move |action: MenuAction| match action {
        MenuAction::InstallExtension => {
            select_key.set(select_key.get() + 1);
            show_install_hint.set(true);
            open_url(CHROME_EXTENSION_URL);
        }
        MenuAction::Reconnect => {
            select_key.set(select_key.get() + 1);
            let sender = reconnect_checks.0.clone();
            let check = check_chrome_extension_installed();
            drop(crate::utils::process_runtime::run_to_end(async move {
                if let Ok(installed) = check.await {
                    let _ = sender.send(installed).await;
                }
            }));
            open_url(CHROME_RECONNECT_URL);
        }
        MenuAction::ManagePermissions => {
            select_key.set(select_key.get() + 1);
            open_url(CHROME_PERMISSIONS_URL);
        }
        MenuAction::ToggleDefault => {
            let new_value = !enabled_by_default.get();
            let _ = crate::utils::config::save_global_config(|current| {
                current.claude_in_chrome_default_enabled = Some(new_value);
            });
            enabled_by_default.set(new_value);
        }
    };

    if cancelled.get() {
        cancelled.set(false);
        (props.on_done)(LocalCommandUiDone::default());
    }

    let mut options = Vec::new();
    let mut option_labels: BTreeMap<String, SelectOptionLabel> = BTreeMap::new();
    let requires_extension_suffix = if is_extension_installed.get() {
        ""
    } else {
        " (requires extension)"
    };

    if !is_extension_installed.get() && !is_homespace {
        options.push(SelectOptionData {
            label: "Install Chrome extension".to_string(),
            value: MenuAction::InstallExtension.value().to_string(),
            ..Default::default()
        });
    }

    for (label, action) in [
        ("Manage permissions", MenuAction::ManagePermissions),
        ("Reconnect extension", MenuAction::Reconnect),
    ] {
        // `<><Text>{label}</Text><Text dimColor>{suffix}</Text></>`.
        let mut suffix = StyledSegment::new(requires_extension_suffix);
        suffix.styles.color = Some(theme.inactive);
        option_labels.insert(
            action.value().to_string(),
            vec![StyledSegment::new(label), suffix],
        );
        options.push(SelectOptionData {
            label: format!("{label}{requires_extension_suffix}"),
            value: action.value().to_string(),
            ..Default::default()
        });
    }
    options.push(SelectOptionData {
        label: format!(
            "Enabled by default: {}",
            if enabled_by_default.get() {
                "Yes"
            } else {
                "No"
            }
        ),
        value: MenuAction::ToggleDefault.value().to_string(),
        ..Default::default()
    });

    let is_subscription_required = !has_internal_capability(InternalCapability::Authentication)
        && !props.is_claude_ai_subscriber;
    let is_disabled = props.is_wsl || is_subscription_required;

    let status = if is_connected {
        styled("Enabled", theme.success)
    } else {
        styled("Disabled", theme.inactive)
    };
    let extension = if is_extension_installed.get() {
        styled("Installed", theme.success)
    } else {
        styled("Not detected", theme.warning)
    };
    let usage = vec![
        styled("Usage: ", theme.inactive),
        StyledSegment::new("claude --chrome"),
        styled(" or ", theme.inactive),
        StyledSegment::new("claude --no-chrome"),
    ];

    element! {
        Dialog(
            title: "Claude in Chrome (Beta)".to_string(),
            color: Some(theme.chrome_yellow),
            on_cancel: move |_| cancelled.set(true),
        ) {
            View(flex_direction: FlexDirection::Column, gap: 1) {
                Text(
                    content: "Claude in Chrome works with the Chrome extension to let you control your browser directly from Claude Code. Navigate websites, fill forms, capture screenshots, record GIFs, and debug with console logs and network requests.",
                    wrap: TextWrap::Wrap,
                )

                #(props.is_wsl.then(|| element! {
                    Text(
                        content: "Claude in Chrome is not supported in WSL at this time.",
                        color: theme.error,
                        wrap: TextWrap::Wrap,
                    )
                }))

                #(is_subscription_required.then(|| element! {
                    Text(
                        content: "Claude in Chrome requires a claude.ai subscription.",
                        color: theme.error,
                        wrap: TextWrap::Wrap,
                    )
                }))

                #((!is_disabled && !is_homespace).then(|| element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(vec![StyledSegment::new("Status: "), status]), wrap: TextWrap::Wrap)
                        Text(segments: Some(vec![StyledSegment::new("Extension: "), extension]), wrap: TextWrap::Wrap)
                    }
                }))
                #((!is_disabled).then(|| element! {
                    ClaudeInChromeMenuSelect(
                        key: select_key.get(),
                        options: options,
                        option_labels: option_labels,
                        on_change: move |action| handle_action(action),
                    )
                }))

                #((!is_disabled && show_install_hint.get()).then(|| element! {
                    Text(
                        content: "Once installed, select \"Reconnect extension\" to connect.",
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }))

                #((!is_disabled).then(|| element! {
                    Text(segments: Some(usage), wrap: TextWrap::Wrap)
                }))

                #((!is_disabled).then(|| element! {
                    Text(
                        content: "Site-level permissions are inherited from the Chrome extension. Manage permissions in the Chrome extension settings to control which sites Claude can browse, click, and type on.",
                        color: theme.inactive,
                        wrap: TextWrap::Wrap,
                    )
                }))
                Text(
                    content: "Learn more: https://code.claude.com/docs/en/chrome",
                    color: theme.inactive,
                    wrap: TextWrap::Wrap,
                )
            }
        }
    }
}

/// A run of text in one colour.
fn styled(content: &str, color: Color) -> StyledSegment {
    let mut segment = StyledSegment::new(content);
    segment.styles.color = Some(color);
    segment
}

#[derive(Default, Props)]
struct ClaudeInChromeMenuSelectProps<'a> {
    options: Vec<SelectOptionData>,
    option_labels: BTreeMap<String, SelectOptionLabel>,
    on_change: HandlerMut<'a, MenuAction>,
}

/// L1 (inline Select state carrier, PORTING.md): CC's `<Select key={selectKey}
/// options onChange hideIndexes />` (`:190-195`), its state reset with each
/// new key.
#[component]
fn ClaudeInChromeMenuSelect<'a>(
    props: &mut ClaudeInChromeMenuSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = props.options.clone();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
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
    if let Some(action) = events
        .take_accepted()
        .as_deref()
        .and_then(MenuAction::from_value)
    {
        (props.on_change)(action);
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            hide_indexes: true,
            options: options,
            option_labels: props.option_labels.clone(),
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
    }
}
