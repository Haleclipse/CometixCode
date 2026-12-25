//! The `claude setup-token`, `claude doctor` and `claude install` handlers.
//! Maps to: CC `cli/handlers/util.tsx`.

use crate::cli::exit::cli_error;
use crate::components::console_oauth_flow::{ConsoleOAuthFlow, ConsoleOAuthMode};
use crate::components::logo_v2::welcome_v2::WelcomeV2;
use crate::keybindings::keybinding_provider_setup::KeybindingSetup;
use crate::screens::doctor::Doctor;
use crate::services::mcp::mcp_connection_manager::McpConnectionManager;
use crate::state::app_state::{AppStateProvider, ProviderChildren};
use crate::state::store::OnChangeFn;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::io::IsTerminal as _;
use std::sync::Arc;

const STARTING_MESSAGE: &str = "This will guide you through long-lived (1-year) auth token setup for your Claude account. Claude subscription required.";

#[derive(Default, Props)]
struct SetupTokenScreenProps {
    show_auth_warning: bool,
}

/// What `setupTokenHandler` renders (`util.tsx:28-55`).
#[component]
fn SetupTokenScreen(
    props: &SetupTokenScreenProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let app = hooks.use_app();
    // Ink's raw mode flags (`App.tsx:304-310`), as the interactive root's.
    hooks
        .use_context_mut::<SystemContext>()
        .set_keyboard_enhancement_flags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
    element! {
        View(flex_direction: FlexDirection::Column, gap: 1) {
            WelcomeV2
            #(props.show_auth_warning.then(|| element! {
                View(flex_direction: FlexDirection::Column) {
                    Text(
                        content: "Warning: You already have authentication configured via environment variable or API key helper.",
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                    Text(
                        content: "The setup-token command will create a new OAuth token which you can use instead.",
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }
            }))
            ConsoleOAuthFlow(
                mode: ConsoleOAuthMode::SetupToken,
                starting_message: Some(STARTING_MESSAGE.to_string()),
                on_done: move |()| {
                    let mut app = app;
                    app.exit();
                },
            )
        }
    }
}

/// Maps to: CC `DoctorWithPlugins` (`util.tsx:66-77`).
#[component]
fn DoctorWithPlugins(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    crate::hooks::use_manage_plugins::use_manage_plugins(&mut hooks, true);
    let mut app = hooks.use_app();
    element! {
        Doctor(
            on_done: move |_| app.exit(),
            keybinding_customization_enabled: crate::keybindings::load_user_bindings::is_keybinding_customization_enabled(),
            keybindings_path: crate::keybindings::load_user_bindings::get_keybindings_path().display().to_string(),
            keybinding_warnings: crate::keybindings::load_user_bindings::get_cached_keybinding_warnings(),
        )
    }
}

/// What `doctorHandler` renders (`util.tsx:83-98`).
#[component]
fn DoctorScreen(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let store = crate::state::app_state::use_app_state_store(&mut hooks);
    // Ink's raw mode flags (`App.tsx:304-310`), as the interactive root's.
    hooks
        .use_context_mut::<SystemContext>()
        .set_keyboard_enhancement_flags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
    // One value for the mount: the manager's effects run again for another.
    let mcp_startup = hooks.use_const(|| {
        Arc::new(crate::main::McpStartupConfig {
            bare: crate::utils::env_utils::is_bare_mode(),
            ..Default::default()
        })
    });
    element! {
        McpConnectionManager(app_store: Some(store), mcp_startup: Some(mcp_startup)) {
            DoctorWithPlugins
        }
    }
}

/// `createRoot(getBaseRenderOptions(false))` of the two commands
/// (`main.tsx:6029`, `:6149`) and their `root.render`, until the screen exits:
/// `process.exit(0)`.
fn render_screen(
    rt: &tokio::runtime::Runtime,
    on_change_app_state: Option<OnChangeFn>,
    screen: impl Fn() -> AnyElement<'static> + Send + Sync + 'static,
) -> i32 {
    crate::utils::render_options::get_stdin_override();
    // With no terminal to read from, Ink shows its raw mode error and the
    // process ends with 0.
    if !std::io::stdin().is_terminal() {
        eprintln!("Raw mode is not supported on the current process.stdin");
        return 0;
    }

    let children = ProviderChildren::new(move || {
        let screen = screen();
        element! {
            KeybindingSetup {
                #(vec![screen])
            }
        }
        .into_any()
    });
    let mut app = element! {
        ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
            AppStateProvider(children: children, on_change_app_state: on_change_app_state)
        }
    };
    // Ink's App ends the early capture as it mounts (`App.tsx:292-295`).
    crate::utils::early_input::stop_capturing_early_input();
    let rendered = rt.block_on(async {
        app.render_loop()
            .ignore_ctrl_c()
            .stdout(crate::utils::asciicast::RecordingStdout(std::io::stdout()))
            .await
    });
    match rendered {
        Ok(()) => 0,
        Err(error) => cli_error(Some(&error.to_string())),
    }
}

/// Maps to: CC `setupTokenHandler` (`util.tsx:20-59`).
pub fn setup_token_handler(rt: &tokio::runtime::Runtime) -> i32 {
    crate::services::analytics::log_event("tengu_setup_token_command", serde_json::json!({}));
    let show_auth_warning = !crate::utils::auth::is_anthropic_auth_enabled();
    render_screen(
        rt,
        Some(crate::state::on_change_app_state::default_on_change()),
        move || element! { SetupTokenScreen(show_auth_warning: show_auth_warning) }.into_any(),
    )
}

/// Maps to: CC `doctorHandler` (`util.tsx:79-102`).
pub fn doctor_handler(rt: &tokio::runtime::Runtime) -> i32 {
    crate::services::analytics::log_event("tengu_doctor_command", serde_json::json!({}));
    render_screen(rt, None, || element! { DoctorScreen }.into_any())
}

/// Maps to: CC `installHandler` (`util.tsx:105-127`), as its failed install
/// ends (`commands/install.tsx:283-287`, exit 1).
///
/// `@cometix offset:` CC installs Anthropic's native build, which is not this
/// program, and nothing publishes builds of this one; so it installs nothing,
/// whatever the target, and its `--force` hint is left out.
pub fn install_handler() -> i32 {
    let title = format!(
        "{} Installation failed",
        crate::constants::figures::figures().cross
    );
    println!("{}\n", chalk::red(&title));
    println!(
        "{}",
        chalk::red("This version of Cometix Code has no native build to install.")
    );
    1
}
