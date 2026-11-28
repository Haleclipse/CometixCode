//! Maps to: CC `components/ConsoleOAuthFlow.tsx`:1-635.
//!
//! The login screen: the method choice, the browser and pasted-code flow of
//! `OAuthService`, token installation and the forced-organization check, the
//! setup-token result and the retry path. `startOAuth` runs on the process
//! runtime, as CC's promise runs whether or not the screen stays mounted; its
//! status updates reach the screen over a channel the screen drops on
//! unmount, as React drops a setState after unmount. With the L2 OAuth gate
//! closed the callback listener refuses to start, so the flow ends in the
//! error state with the refusal's message.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
use crate::components::spinner::Spinner;
use crate::components::text_input::TextInput;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::services::analytics::log_event;
use crate::services::oauth::{OAuthService, StartOAuthFlowOptions};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub(crate) const PASTE_HERE_MSG: &str = "Paste code here if prompted > ";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum ConsoleOAuthMode {
    #[default]
    Login,
    SetupToken,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ForceLoginMethod {
    ClaudeAi,
    Console,
}

impl ForceLoginMethod {
    /// The settings' `forceLoginMethod` (`z.enum(['claudeai', 'console'])`).
    fn from_setting(value: &str) -> Option<Self> {
        match value {
            "claudeai" => Some(Self::ClaudeAi),
            "console" => Some(Self::Console),
            _ => None,
        }
    }
}

/// Maps to: CC `:55-60` `forcedMethodMessage`.
pub(crate) fn forced_method_message(method: Option<ForceLoginMethod>) -> Option<&'static str> {
    match method {
        Some(ForceLoginMethod::ClaudeAi) => {
            Some("Login method pre-selected: Subscription Plan (Claude Pro/Max)")
        }
        Some(ForceLoginMethod::Console) => {
            Some("Login method pre-selected: API Usage Billing (Anthropic Console)")
        }
        None => None,
    }
}

/// Maps to: CC `:30-42` `OAuthStatus`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum OAuthStatus {
    /// Initial state, waiting to select login method
    #[default]
    Idle,
    /// Show platform setup info (Bedrock/Vertex/Foundry)
    PlatformSetup,
    /// Flow started, waiting for browser to open
    ReadyToStart,
    /// Browser opened, waiting for user to login
    WaitingForLogin {
        url: String,
    },
    /// Got access token, creating API key
    // CC's type and render keep it (`:35`, `:581-589`); nothing in 2.1.88
    // sets it.
    #[allow(dead_code)]
    CreatingApiKey,
    AboutToRetry {
        next_state: Box<OAuthStatus>,
    },
    Success {
        token: Option<String>,
    },
    Error {
        message: String,
        to_retry: Option<Box<OAuthStatus>>,
    },
}

/// Maps to: CC `:64-72`, the initial status.
fn initial_status(
    mode: ConsoleOAuthMode,
    force_login_method: Option<ForceLoginMethod>,
) -> OAuthStatus {
    if mode == ConsoleOAuthMode::SetupToken || force_login_method.is_some() {
        OAuthStatus::ReadyToStart
    } else {
        OAuthStatus::Idle
    }
}

/// The status a failed flow retries into (CC `:227-230`, `:266-268`).
fn retry_status(mode: ConsoleOAuthMode) -> OAuthStatus {
    match mode {
        ConsoleOAuthMode::SetupToken => OAuthStatus::ReadyToStart,
        ConsoleOAuthMode::Login => OAuthStatus::Idle,
    }
}

/// CC `setOAuthStatus`. React gives each status a new object, which re-runs
/// the effects that depend on it; `revision` stands for that identity, so a
/// pending timer can tell whether the status it was set for still holds.
fn set_status(mut status: State<OAuthStatus>, mut revision: State<u64>, next: OAuthStatus) {
    status.set(next);
    revision.set(revision.get().wrapping_add(1));
}

/// What the flow, running off the screen, asks the screen to do.
enum FlowUpdate {
    /// CC's `authURLHandler` (`:201-204`): wait for the login and show the
    /// paste prompt 3 s later.
    AuthUrl(String),
    Status(OAuthStatus),
}

/// CC `getSSLErrorHint(err)`. The port's errors carry no Node error code,
/// so this sees only what `ApiErrorInfo` recovers from one.
fn ssl_error_hint(error: &anyhow::Error) -> Option<String> {
    crate::services::api::error_utils::get_ssl_error_hint(
        &crate::services::api::errors::ApiErrorInfo::from_error(error),
    )
}

/// Maps to: CC `:195-276` `startOAuth`.
async fn start_oauth(
    oauth_service: Arc<OAuthService>,
    updates: async_channel::Sender<FlowUpdate>,
    login_with_claude_ai: bool,
    mode: ConsoleOAuthMode,
    org_uuid: Option<String>,
) {
    let set_status = |status| {
        let _ = updates.try_send(FlowUpdate::Status(status));
    };
    let result: anyhow::Result<()> = async {
        log_event(
            "tengu_oauth_flow_start",
            json!({ "loginWithClaudeAi": login_with_claude_ai }),
        );

        let handler_updates = updates.clone();
        let setup_token = mode == ConsoleOAuthMode::SetupToken;
        let result = match oauth_service
            .start_oauth_flow(
                move |url, _| async move {
                    let _ = handler_updates.send(FlowUpdate::AuthUrl(url)).await;
                },
                StartOAuthFlowOptions {
                    login_with_claude_ai,
                    inference_only: setup_token,
                    // 1 year for setup-token
                    expires_in: setup_token.then_some(365 * 24 * 60 * 60),
                    org_uuid,
                    ..Default::default()
                },
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                // CC's `.catch` (`:212-237`) also sets an error status — the
                // SSL hint, or for a "Token exchange failed" error a friendlier
                // message — then rethrows, and the outer catch's status
                // replaces it a microtask later, before React renders or any
                // input runs. Only the outer one is sent, after both events
                // are logged, so the screen shows no status CC never shows.
                let message = error.to_string();
                let ssl_hint = ssl_error_hint(&error);
                log_event(
                    "tengu_oauth_token_exchange_error",
                    json!({ "error": message, "ssl_error": ssl_hint.is_some() }),
                );
                return Err(error);
            }
        };

        if setup_token {
            // For setup-token mode, return the OAuth access token directly (it
            // can be used as an API key). Don't save to keychain - the token is
            // displayed for manual use with CLAUDE_CODE_OAUTH_TOKEN
            set_status(OAuthStatus::Success {
                token: Some(result.access_token),
            });
        } else {
            crate::cli::handlers::auth::install_oauth_tokens(&result).await?;

            if let crate::utils::auth::OrgValidationResult::Invalid { message } =
                crate::utils::auth::validate_force_login_org().await?
            {
                return Err(anyhow::Error::msg(message));
            }

            set_status(OAuthStatus::Success { token: None });
            // CC `void sendNotification({ message: 'Claude Code login
            // successful', notificationType: 'auth_success' }, terminal)`:
            // services/notifier.ts's send (notification hooks, the terminal
            // channel) is not ported.
        }
        Ok(())
    }
    .await;
    if let Err(error) = result {
        let error_message = error.to_string();
        let ssl_hint = ssl_error_hint(&error);
        log_event(
            "tengu_oauth_error",
            json!({ "error": error_message, "ssl_error": ssl_hint.is_some() }),
        );
        // Sent after the event: CC's setState and logEvent order is not
        // observable, and a frame showing the error then shows the events
        // logged.
        set_status(OAuthStatus::Error {
            message: ssl_hint.unwrap_or(error_message),
            to_retry: Some(Box::new(retry_status(mode))),
        });
    }
}

/// CC `:76` `useState(() => new OAuthService())` and `:318-323`, the
/// cleanup when the screen unmounts. iocraft has no unmount effect; the hook
/// holding the service drops with the component.
struct OAuthServiceCleanup(Arc<OAuthService>);

/// The service of the screen mounted last, for tests of its cleanup.
/// Process-wide, which only nextest's process per test makes safe.
#[cfg(test)]
static LAST_OAUTH_SERVICE: std::sync::Mutex<Option<Arc<OAuthService>>> =
    std::sync::Mutex::new(None);

/// The update channel of the screen mounted last, for tests of the states
/// the closed OAuth gate keeps the flow from reaching (a success).
#[cfg(test)]
static LAST_FLOW_UPDATES: std::sync::Mutex<Option<async_channel::Sender<FlowUpdate>>> =
    std::sync::Mutex::new(None);

/// Sends `status` to the screen mounted last as its flow would.
#[cfg(test)]
pub(crate) fn send_flow_status_for_test(status: OAuthStatus) {
    let sender = LAST_FLOW_UPDATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("a ConsoleOAuthFlow is mounted");
    sender.try_send(FlowUpdate::Status(status)).unwrap();
}

impl Hook for OAuthServiceCleanup {}

impl Drop for OAuthServiceCleanup {
    fn drop(&mut self) {
        self.0.cleanup();
    }
}

#[derive(Default, Props)]
pub(crate) struct ConsoleOAuthFlowProps {
    /// CC `onDone()`.
    pub on_done: Handler<()>,
    pub starting_message: Option<String>,
    /// CC `mode = 'login'`.
    pub mode: ConsoleOAuthMode,
    /// CC `forceLoginMethod`; the settings' when absent.
    pub force_login_method: Option<ForceLoginMethod>,
    /// Native transport for PORTING.md A5, not a CC prop: the stores of the
    /// slash command that opened the screen, which the flow runs in. Mounted
    /// as plain UI (onboarding, teleport) it captures none.
    pub async_context: Option<crate::utils::process_runtime::AsyncContextSnapshot>,
}

/// Maps to: CC `components/ConsoleOAuthFlow.tsx:46-386`.
#[component]
pub(crate) fn ConsoleOAuthFlow(
    props: &ConsoleOAuthFlowProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let settings = crate::utils::settings::get_initial_settings();
    let force_login_method = props.force_login_method.or_else(|| {
        settings
            .force_login_method
            .as_deref()
            .and_then(ForceLoginMethod::from_setting)
    });
    let org_uuid = settings.force_login_org_uuid;
    let forced_method_message = forced_method_message(force_login_method).map(str::to_string);
    let mode = props.mode;

    let oauth_status = hooks.use_state(|| initial_status(mode, force_login_method));
    let status_revision = hooks.use_state(|| 0u64);
    let mut pasted_code = hooks.use_state(String::new);
    let cursor_offset = hooks.use_state(|| 0usize);
    let oauth_service = hooks
        .use_hook(|| {
            let oauth_service = Arc::new(OAuthService::new());
            #[cfg(test)]
            {
                *LAST_OAUTH_SERVICE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(Arc::clone(&oauth_service));
            }
            OAuthServiceCleanup(oauth_service)
        })
        .0
        .clone();
    // Use Claude AI auth for setup-token mode to support user:inference scope
    let login_with_claude_ai = hooks.use_state(|| {
        mode == ConsoleOAuthMode::SetupToken
            || force_login_method == Some(ForceLoginMethod::ClaudeAi)
    });
    // After a few seconds we suggest the user to copy/paste url if the
    // browser did not open automatically. In this flow we expect the user to
    // copy the code from the browser and paste it in the terminal
    let mut show_paste_prompt = hooks.use_state(|| false);
    let mut url_copied = hooks.use_state(|| false);

    let text_input_columns =
        (hooks.use_terminal_size().0 as usize).saturating_sub(PASTE_HERE_MSG.len() + 1);

    // Log forced login method on mount
    hooks.use_effect(
        move || match force_login_method {
            Some(ForceLoginMethod::ClaudeAi) => log_event("tengu_oauth_claudeai_forced", json!({})),
            Some(ForceLoginMethod::Console) => log_event("tengu_oauth_console_forced", json!({})),
            None => {}
        },
        force_login_method,
    );

    let status = oauth_status.read().clone();
    let revision = status_revision.get();

    // Retry logic
    let retry_timer =
        hooks.use_async_handler(move |(set_at, next): (u64, OAuthStatus)| async move {
            futures_timer::Delay::new(Duration::from_millis(1000)).await;
            if status_revision.get() == set_at {
                set_status(oauth_status, status_revision, next);
            }
        });
    hooks.use_effect(
        {
            let status = status.clone();
            move || {
                if let OAuthStatus::AboutToRetry { next_state } = status {
                    retry_timer((revision, *next_state));
                }
            }
        },
        revision,
    );

    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let login_with_claude_ai_now = login_with_claude_ai.get();

    // Handle Enter to continue on success state
    let is_success = matches!(status, OAuthStatus::Success { .. });
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        ContextName::Confirmation,
        move || is_success && mode != ConsoleOAuthMode::SetupToken,
        {
            let on_done = props.on_done.clone();
            move || {
                log_event(
                    "tengu_oauth_success",
                    json!({ "loginWithClaudeAi": login_with_claude_ai_now }),
                );
                on_done(());
                true
            }
        },
    );

    // Handle Enter to continue from platform setup
    let is_platform_setup = status == OAuthStatus::PlatformSetup;
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        ContextName::Confirmation,
        move || is_platform_setup,
        move || {
            set_status(oauth_status, status_revision, OAuthStatus::Idle);
            true
        },
    );

    // Handle Enter to retry on error state
    let to_retry = match &status {
        OAuthStatus::Error { to_retry, .. } => to_retry.clone(),
        _ => None,
    };
    let can_retry = to_retry.is_some();
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:yes",
        ContextName::Confirmation,
        move || can_retry,
        move || {
            if let Some(next_state) = to_retry.clone() {
                let mut pasted_code = pasted_code;
                pasted_code.set(String::new());
                set_status(
                    oauth_status,
                    status_revision,
                    OAuthStatus::AboutToRetry { next_state },
                );
            }
            true
        },
    );

    // CC `:149-163`: a lone `c` in the paste prompt copies the URL instead.
    let (stdout, _) = hooks.use_output();
    let copied = hooks.use_async_handler(move |copy: tokio::task::JoinHandle<()>| async move {
        if copy.await.is_err() {
            return;
        }
        url_copied.set(true);
        futures_timer::Delay::new(Duration::from_millis(2000)).await;
        url_copied.set(false);
    });
    hooks.use_effect(
        {
            let pasted = pasted_code.read().clone();
            let status = status.clone();
            let show = show_paste_prompt.get();
            let already_copied = url_copied.get();
            move || {
                let OAuthStatus::WaitingForLogin { url } = status else {
                    return;
                };
                if pasted != "c" || !show || already_copied {
                    return;
                }
                let clipboard = stdout.prepare_clipboard(&url);
                // setClipboard's promise and its raw write run to their end
                // whether or not the screen stays; only the state it sets is
                // dropped with the screen.
                if let Some(runtime) =
                    crate::utils::process_runtime::runtime_handle_for_detached_work()
                {
                    copied(runtime.spawn(async move {
                        let raw = clipboard.await;
                        if !raw.is_empty()
                            && let Err(error) = stdout.write_control_sequence_and_wait(raw).await
                        {
                            crate::utils::debug::log_for_debugging(&error.to_string());
                        }
                    }));
                }
                pasted_code.set(String::new());
            }
        },
        (
            pasted_code.read().clone(),
            revision,
            show_paste_prompt.get(),
            url_copied.get(),
        ),
    );

    // The flow's updates, applied while the screen is mounted.
    let (updates_sender, updates) = hooks.use_const(|| {
        let (sender, receiver) = async_channel::unbounded();
        #[cfg(test)]
        {
            *LAST_FLOW_UPDATES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender.clone());
        }
        (sender, Arc::new(receiver))
    });
    let paste_prompt_timer = hooks.use_async_handler(move |(): ()| async move {
        futures_timer::Delay::new(Duration::from_millis(3000)).await;
        show_paste_prompt.set(true);
    });
    hooks.use_future(async move {
        while let Ok(update) = updates.recv().await {
            match update {
                FlowUpdate::AuthUrl(url) => {
                    set_status(
                        oauth_status,
                        status_revision,
                        OAuthStatus::WaitingForLogin { url },
                    );
                    paste_prompt_timer(());
                }
                FlowUpdate::Status(next) => set_status(oauth_status, status_revision, next),
            }
        }
    });

    // CC `:278-298`: start the flow on the next tick once ready. Nothing runs
    // between this effect and the spawn, so `pendingOAuthStartRef` has
    // nothing to guard.
    let is_ready_to_start = status == OAuthStatus::ReadyToStart;
    hooks.use_effect(
        {
            let oauth_service = Arc::clone(&oauth_service);
            let org_uuid = org_uuid.clone();
            let async_context = props.async_context.clone();
            move || {
                if !is_ready_to_start {
                    return;
                }
                let Some(runtime) =
                    crate::utils::process_runtime::runtime_handle_for_detached_work()
                else {
                    crate::utils::debug::log_for_debugging(
                        "ConsoleOAuthFlow: no process runtime to start the OAuth flow",
                    );
                    return;
                };
                let flow = start_oauth(
                    oauth_service,
                    updates_sender,
                    login_with_claude_ai_now,
                    mode,
                    org_uuid,
                );
                match async_context {
                    Some(async_context) => runtime.spawn(async_context.scope(flow)),
                    None => runtime.spawn(flow),
                };
            }
        },
        (
            std::mem::discriminant(&status),
            login_with_claude_ai_now,
            mode,
            org_uuid.clone(),
        ),
    );

    // Auto-exit for setup-token mode
    let auto_exit = hooks.use_async_handler({
        let on_done = props.on_done.clone();
        move |(set_at, login): (u64, bool)| {
            let on_done = on_done.clone();
            async move {
                // Delay to ensure static content is fully rendered before exiting
                futures_timer::Delay::new(Duration::from_millis(500)).await;
                if status_revision.get() != set_at || login_with_claude_ai.get() != login {
                    return;
                }
                log_event("tengu_oauth_success", json!({ "loginWithClaudeAi": login }));
                // Don't clear terminal so the token remains visible
                on_done(());
            }
        }
    });
    hooks.use_effect(
        move || {
            if mode == ConsoleOAuthMode::SetupToken && is_success {
                auto_exit((revision, login_with_claude_ai_now));
            }
        },
        (revision, mode, login_with_claude_ai_now),
    );

    // CC `:165-193` `handleSubmitCode`. `handleManualAuthCodeInput` cannot
    // fail here, so the catch has nothing to catch.
    let handle_submit_code = Handler::from({
        let oauth_service = Arc::clone(&oauth_service);
        move |(value, url): (String, String)| {
            // Expecting format "authorizationCode#state" from the authorization callback URL
            let mut parts = value.split('#');
            let authorization_code = parts.next().unwrap_or_default();
            let state = parts.next().unwrap_or_default();
            if authorization_code.is_empty() || state.is_empty() {
                set_status(
                    oauth_status,
                    status_revision,
                    OAuthStatus::Error {
                        message: "Invalid code. Please make sure the full code was copied"
                            .to_string(),
                        to_retry: Some(Box::new(OAuthStatus::WaitingForLogin { url })),
                    },
                );
                return;
            }
            // Track which path the user is taking (manual code entry)
            log_event("tengu_oauth_manual_entry", json!({}));
            oauth_service.handle_manual_auth_code_input(authorization_code, state);
        }
    });
    let set_oauth_status =
        Handler::from(move |next: OAuthStatus| set_status(oauth_status, status_revision, next));
    let set_login_with_claude_ai = Handler::from(move |value: bool| {
        let mut login_with_claude_ai = login_with_claude_ai;
        login_with_claude_ai.set(value);
    });

    let show_paste_prompt_now = show_paste_prompt.get();
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            #(match &status {
                OAuthStatus::WaitingForLogin { url } if show_paste_prompt_now => {
                    Some(render_url_to_copy(url, url_copied.get(), theme))
                }
                _ => None,
            })
            #(match &status {
                OAuthStatus::Success { token: Some(token) }
                    if mode == ConsoleOAuthMode::SetupToken && !token.is_empty() =>
                {
                    Some(render_setup_token_success(token.clone(), theme))
                }
                _ => None,
            })
            View(padding_left: 1u32, flex_direction: FlexDirection::Column, row_gap: 1u32) {
                OAuthStatusMessage(
                    oauth_status: status.clone(),
                    mode: mode,
                    starting_message: props.starting_message.clone(),
                    forced_method_message: forced_method_message,
                    show_paste_prompt: show_paste_prompt_now,
                    pasted_code: Some(pasted_code),
                    cursor_offset: Some(cursor_offset),
                    text_input_columns: text_input_columns,
                    handle_submit_code: handle_submit_code,
                    set_oauth_status: set_oauth_status,
                    set_login_with_claude_ai: set_login_with_claude_ai,
                )
            }
        }
    }
}

/// CC `:327-345`: the hint, then the URL as a dim Link (OSC 8 where the
/// terminal supports it, so the wrapped URL stays one link).
fn render_url_to_copy(url: &str, url_copied: bool, theme: Theme) -> AnyElement<'static> {
    let mut link = link_segment(url.to_string(), None, None, None);
    link.styles.dim = Some(true);
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_bottom: 1u32) {
            View(padding_left: 1u32, padding_right: 1u32, flex_direction: FlexDirection::Row) {
                Text(content: "Browser didn't open? Use the url below to sign in ".to_string(), dim: true, wrap: TextWrap::NoWrap)
                #(if url_copied {
                    element! { Text(content: "(Copied!)".to_string(), color: theme.success, wrap: TextWrap::NoWrap) }.into_any()
                } else {
                    element! {
                        KeyboardShortcutHint(shortcut: "c".to_string(), action: "copy".to_string(), parens: true, dim: true)
                    }.into_any()
                })
            }
            Text(segments: Some(vec![link]), wrap: TextWrap::Wrap)
        }
    }
    .into_any()
}

fn render_setup_token_success(token: String, theme: Theme) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_top: 1u32) {
            Text(content: "✓ Long-lived authentication token created successfully!".to_string(), color: theme.success)
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: "Your OAuth token (valid for 1 year):".to_string())
                Text(content: token, color: theme.warning)
                Text(content: "Store this token securely. You won't be able to see it again.".to_string(), dim: true)
                Text(content: "Use this token by setting: export CLAUDE_CODE_OAUTH_TOKEN=<token>".to_string(), dim: true)
            }
        }
    }
    .into_any()
}

#[derive(Default, Props)]
pub(crate) struct OAuthStatusMessageProps {
    pub oauth_status: OAuthStatus,
    pub mode: ConsoleOAuthMode,
    pub starting_message: Option<String>,
    pub forced_method_message: Option<String>,
    pub show_paste_prompt: bool,
    /// CC `pastedCode` / `setPastedCode`.
    pub pasted_code: Option<State<String>>,
    /// CC `cursorOffset` / `setCursorOffset`.
    pub cursor_offset: Option<State<usize>>,
    pub text_input_columns: usize,
    /// CC `handleSubmitCode(value, url)`.
    pub handle_submit_code: Handler<(String, String)>,
    pub set_oauth_status: Handler<OAuthStatus>,
    pub set_login_with_claude_ai: Handler<bool>,
}

/// Maps to: CC `components/ConsoleOAuthFlow.tsx:404-635` `OAuthStatusMessage`.
#[component]
pub(crate) fn OAuthStatusMessage(
    props: &OAuthStatusMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    match &props.oauth_status {
        OAuthStatus::Idle => render_idle(
            props.starting_message.clone(),
            props.set_oauth_status.clone(),
            props.set_login_with_claude_ai.clone(),
        ),
        OAuthStatus::PlatformSetup => render_platform_setup(theme),
        OAuthStatus::WaitingForLogin { url } => render_waiting_for_login(
            props.forced_method_message.clone(),
            props.show_paste_prompt,
            props.pasted_code,
            props.cursor_offset,
            props.text_input_columns,
            props.handle_submit_code.clone(),
            url.clone(),
        ),
        OAuthStatus::CreatingApiKey => render_creating_api_key(),
        OAuthStatus::AboutToRetry { .. } => element! {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: "Retrying…".to_string(), color: theme.permission)
            }
        }
        .into_any(),
        OAuthStatus::Success { token } => render_success(props.mode, token, theme),
        OAuthStatus::Error { message, to_retry } => {
            render_error(message, to_retry.is_some(), theme)
        }
        // CC `default: return null` (ready_to_start).
        OAuthStatus::ReadyToStart => element! { View }.into_any(),
    }
}

/// CC `:432-492`: the method choice, logged, then the platform screen or the
/// flow.
fn render_idle(
    starting_message: Option<String>,
    set_oauth_status: Handler<OAuthStatus>,
    set_login_with_claude_ai: Handler<bool>,
) -> AnyElement<'static> {
    let on_change = move |value: String| {
        if value == "platform" {
            log_event("tengu_oauth_platform_selected", json!({}));
            set_oauth_status(OAuthStatus::PlatformSetup);
        } else {
            set_oauth_status(OAuthStatus::ReadyToStart);
            if value == "claudeai" {
                log_event("tengu_oauth_claudeai_selected", json!({}));
                set_login_with_claude_ai(true);
            } else {
                log_event("tengu_oauth_console_selected", json!({}));
                set_login_with_claude_ai(false);
            }
        }
    };
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, margin_top: 1u32) {
            Text(
                content: starting_message.unwrap_or_else(|| "Claude Code can be used with your Claude subscription or billed based on API usage through your Console account.".to_string()),
                weight: Weight::Bold,
                wrap: TextWrap::Wrap,
            )
            Text(content: "Select login method:".to_string())
            View {
                LoginMethodSelect(on_change: on_change)
            }
        }
    }
    .into_any()
}

fn login_method_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Claude account with subscription · Pro, Max, Team, or Enterprise\n".to_string(),
            value: "claudeai".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Anthropic Console account · API usage billing\n".to_string(),
            value: "console".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "3rd-party platform · Amazon Bedrock, Microsoft Foundry, or Vertex AI\n"
                .to_string(),
            value: "platform".to_string(),
            ..SelectOptionData::default()
        },
    ]
}

#[derive(Default, Props)]
struct LoginMethodSelectProps<'a> {
    /// CC `onChange`.
    on_change: HandlerMut<'a, String>,
}

/// L1 (inline Select state carrier, PORTING.md): CC `:432-493`'s `Select`,
/// with no `onCancel` (the enclosing Dialog takes Esc) and the default five
/// visible options.
#[component]
fn LoginMethodSelect<'a>(
    props: &mut LoginMethodSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let options = login_method_options();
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
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    // CC :434-475 Text labels: child inactive hints and explicit final newline.
    let mut option_labels = BTreeMap::new();
    for (value, prefix, hint) in [
        (
            "claudeai",
            "Claude account with subscription · ",
            "Pro, Max, Team, or Enterprise",
        ),
        (
            "console",
            "Anthropic Console account · ",
            "API usage billing",
        ),
        (
            "platform",
            "3rd-party platform · ",
            "Amazon Bedrock, Microsoft Foundry, or Vertex AI",
        ),
    ] {
        let mut hint_segment = StyledSegment::new(hint);
        hint_segment.styles.color = Some(theme.inactive);
        option_labels.insert(
            value.to_string(),
            vec![
                StyledSegment::new(prefix),
                hint_segment,
                StyledSegment::new("\n"),
            ],
        );
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: options,
            option_labels,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::Compact,
        )
    }
}

fn render_platform_setup(theme: Theme) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, margin_top: 1u32) {
            Text(content: "Using 3rd-party platforms".to_string(), weight: Weight::Bold)
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: "Claude Code supports Amazon Bedrock, Microsoft Foundry, and Vertex AI. Set the required environment variables, then restart Claude Code.".to_string(), wrap: TextWrap::Wrap)
                Text(content: "If you are part of an enterprise organization, contact your administrator for setup instructions.".to_string(), wrap: TextWrap::Wrap)
                View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                    Text(content: "Documentation:".to_string(), weight: Weight::Bold)
                    #([
                        ("· Amazon Bedrock: ", "https://code.claude.com/docs/en/amazon-bedrock"),
                        ("· Microsoft Foundry: ", "https://code.claude.com/docs/en/microsoft-foundry"),
                        ("· Vertex AI: ", "https://code.claude.com/docs/en/google-vertex-ai"),
                    ]
                    .into_iter()
                    .map(|(label, url)| element! {
                        Text(
                            segments: Some(vec![
                                StyledSegment::new(label),
                                link_segment(url.to_string(), None, None, None),
                            ]),
                            wrap: TextWrap::Wrap,
                        )
                    }))
                }
                View(margin_top: 1u32) {
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "Press ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                        Text(content: "Enter".to_string(), color: theme.inactive, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: " to go back to login options.".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                }
            }
        }
    }
    .into_any()
}

/// CC `:546-579`: the spinner until the paste prompt shows, then the masked
/// code input.
fn render_waiting_for_login(
    forced_method_message: Option<String>,
    show_paste_prompt: bool,
    pasted_code: Option<State<String>>,
    cursor_offset: Option<State<usize>>,
    text_input_columns: usize,
    handle_submit_code: Handler<(String, String)>,
    url: String,
) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            #(forced_method_message.map(|message| element! {
                View { Text(content: message, dim: true) }
            }))
            #((!show_paste_prompt).then(|| element! {
                View(flex_direction: FlexDirection::Row) {
                    Spinner
                    Text(content: "Opening browser to sign in…".to_string())
                }
            }))
            #(show_paste_prompt.then(|| element! {
                View(flex_direction: FlexDirection::Row) {
                    Text(content: PASTE_HERE_MSG.to_string(), wrap: TextWrap::NoWrap)
                    TextInput(
                        value: pasted_code,
                        cursor_offset: cursor_offset,
                        columns: text_input_columns,
                        mask: "*".to_string(),
                        on_submit: move |value: String| handle_submit_code((value, url.clone())),
                    )
                }
            }))
        }
    }
    .into_any()
}

fn render_creating_api_key() -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                Spinner
                Text(content: "Creating API key for Claude Code…".to_string())
            }
        }
    }
    .into_any()
}

/// CC `:598-615`; the account's email read as the screen renders.
fn render_success(
    mode: ConsoleOAuthMode,
    token: &Option<String>,
    theme: Theme,
) -> AnyElement<'static> {
    if mode == ConsoleOAuthMode::SetupToken
        && token.as_deref().is_some_and(|token| !token.is_empty())
    {
        return element! { View(flex_direction: FlexDirection::Column) }.into_any();
    }
    let email = crate::utils::auth::get_oauth_account_info()
        .and_then(|account| account.email_address)
        .filter(|email| !email.is_empty());
    element! {
        View(flex_direction: FlexDirection::Column) {
            #(email.map(|email| element! {
                View(flex_direction: FlexDirection::Row) {
                    // CC :604-607: the email's Text inherits the dimColor.
                    Text(content: "Logged in as ".to_string(), dim: true, wrap: TextWrap::NoWrap)
                    Text(content: email, dim: true, wrap: TextWrap::NoWrap)
                }
            }))
            View(flex_direction: FlexDirection::Row) {
                Text(content: "Login successful. Press ".to_string(), color: theme.success, wrap: TextWrap::NoWrap)
                Text(content: "Enter".to_string(), color: theme.success, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                Text(content: " to continue…".to_string(), color: theme.success, wrap: TextWrap::NoWrap)
            }
        }
    }
    .into_any()
}

fn render_error(message: &str, can_retry: bool, theme: Theme) -> AnyElement<'static> {
    let message = message.to_string();
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            Text(content: format!("OAuth error: {message}"), color: theme.error)
            #(if can_retry {
                Some(element! {
                    View(margin_top: 1u32, flex_direction: FlexDirection::Row) {
                        Text(content: "Press ".to_string(), color: theme.permission, wrap: TextWrap::NoWrap)
                        Text(content: "Enter".to_string(), color: theme.permission, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: " to retry.".to_string(), color: theme.permission, wrap: TextWrap::NoWrap)
                    }
                })
            } else {
                None
            })
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE;
    use crate::utils::test_env::{IsolatedProjectSettings, TEST_ENV_LOCK};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The paste prompt as a frame shows it: a canvas line drops its
    /// trailing space.
    const PROMPT: &str = "Paste code here if prompted >";

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn typed(text: &str) -> Vec<TerminalEvent> {
        text.chars().map(|c| key(KeyCode::Char(c))).collect()
    }

    #[derive(Default, Props)]
    struct FlowHarnessProps {
        mode: ConsoleOAuthMode,
        force_login_method: Option<ForceLoginMethod>,
        done: Option<Arc<AtomicUsize>>,
        /// The status F3 sends to the screen as its flow would.
        inject: Option<OAuthStatus>,
    }

    /// The flow under the keybinding runtime it mounts with, and a line
    /// counting its onDone calls; F2 unmounts it, F3 sends it `inject`.
    #[component]
    fn FlowHarness(props: &FlowHarnessProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
            &mut hooks,
            KeybindingRuntime::with_default_bindings(),
        );
        let mut mounted = hooks.use_state(|| true);
        let inject = props.inject.clone();
        hooks.use_terminal_events(move |event| {
            let TerminalEvent::Key(key) = event else {
                return;
            };
            if key.kind != KeyEventKind::Press {
                return;
            }
            match key.code {
                KeyCode::F(2) => mounted.set(false),
                KeyCode::F(3) => send_flow_status_for_test(inject.clone().unwrap()),
                _ => {}
            }
        });
        let done = props.done.clone().unwrap_or_default();
        let done_count = hooks.use_state(|| 0usize);
        let mode = props.mode;
        let force_login_method = props.force_login_method;
        element! {
            ContextProvider(value: Context::owned(runtime)) {
                FocusScope(handle_keys: false) {
                    View(flex_direction: FlexDirection::Column) {
                        #(if mounted.get() {
                            element! {
                                ConsoleOAuthFlow(
                                    on_done: move |()| {
                                        done.fetch_add(1, Ordering::SeqCst);
                                        let mut done_count = done_count;
                                        done_count.set(done_count.get() + 1);
                                    },
                                    mode: mode,
                                    force_login_method: force_login_method,
                                )
                            }.into_any()
                        } else {
                            element! { Text(content: "unmounted".to_string()) }.into_any()
                        })
                        Text(content: format!("done={}", done_count.get()))
                    }
                }
            }
        }
    }

    fn harness(
        mode: ConsoleOAuthMode,
        force_login_method: Option<ForceLoginMethod>,
        done: Arc<AtomicUsize>,
    ) -> AnyElement<'static> {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                    FlowHarness(mode: mode, force_login_method: force_login_method, done: Some(done))
                }
            }
        }
        .into_any()
    }

    fn injecting_harness(mode: ConsoleOAuthMode, inject: OAuthStatus) -> AnyElement<'static> {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                    FlowHarness(mode: mode, inject: Some(inject))
                }
            }
        }
        .into_any()
    }

    /// The `tengu_oauth_*` events logged so far, in order.
    fn oauth_events() -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name.starts_with("tengu_oauth"))
            .collect()
    }

    fn event_names(events: &[(String, serde_json::Value)]) -> Vec<&str> {
        events.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// A callback socket the flow's listener takes instead of binding one
    /// itself (the bind is the L2 gate's closed outlet).
    fn queue_listener_socket() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        crate::services::oauth::queue_listener_socket_for_test(socket);
    }

    fn joined(frames: &[Canvas]) -> Vec<String> {
        frames.iter().map(|frame| frame.to_string()).collect()
    }

    /// CC `:420-495`, `:195-275`, `:131-147`, `:98-104`: choosing the Claude
    /// account starts the flow, whose listener the closed gate refuses; the
    /// error offers a retry, which shows "Retrying…" and, a second later, the
    /// choice again.
    #[test]
    fn a_refused_flow_ends_in_the_error_and_retries_into_the_choice() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let done = Arc::new(AtomicUsize::new(0));
        let played = play_keys(
            harness(ConsoleOAuthMode::Login, None, Arc::clone(&done)),
            (120, 40),
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::Enter)]),
                KeyBatch::after("Press Enter to retry.", vec![key(KeyCode::Enter)]),
                KeyBatch::until(
                    "the choice after the retry",
                    |text| text.contains("Select login method:") && !text.contains("Retrying"),
                    vec![key(KeyCode::Down)],
                ),
            ],
        );
        let frames = joined(&played.frames);
        let error = format!("OAuth error: {OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE}");
        assert!(
            frames.iter().any(|frame| frame.contains(&error)),
            "{frames:#?}"
        );
        assert!(
            frames.iter().any(|frame| frame.contains("Retrying…")),
            "{frames:#?}"
        );
        let events = oauth_events();
        assert_eq!(
            event_names(&events),
            [
                "tengu_oauth_claudeai_selected",
                "tengu_oauth_flow_start",
                "tengu_oauth_token_exchange_error",
                "tengu_oauth_error",
            ]
        );
        assert_eq!(events[1].1, json!({ "loginWithClaudeAi": true }));
        let failure = json!({
            "error": OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE,
            "ssl_error": false,
        });
        assert_eq!(events[2].1, failure);
        assert_eq!(events[3].1, failure);
        assert_eq!(done.load(Ordering::SeqCst), 0);
    }

    /// CC `:478-481`, `:119-129`: the platform option shows the setup notes;
    /// Enter goes back to the choice.
    #[test]
    fn the_platform_notes_go_back_to_the_choice_on_enter() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let played = play_keys(
            harness(ConsoleOAuthMode::Login, None, Arc::default()),
            (120, 40),
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::Down)]),
                KeyBatch::new(vec![key(KeyCode::Down)]),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
                KeyBatch::after("Using 3rd-party platforms", vec![key(KeyCode::Enter)]),
            ],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("Select login method:"), "{last}");
        assert!(!last.contains("Using 3rd-party platforms"), "{last}");
        assert_eq!(
            event_names(&oauth_events()),
            ["tengu_oauth_platform_selected"]
        );
    }

    /// CC `:201-204`, `:546-579`, `:165-193`: once the listener runs the
    /// browser's wait shows, then the paste prompt with the URL; a code
    /// without `#state` is rejected with a retry back into the prompt, and a
    /// full one is masked as it is typed and goes to the exchange (which the
    /// closed gate refuses) with the manual redirect.
    #[test]
    fn the_paste_prompt_masks_a_code_and_hands_it_to_the_flow() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        queue_listener_socket();
        let mut batches = vec![
            KeyBatch::after("Select login method:", vec![key(KeyCode::Enter)]),
            KeyBatch::after(PROMPT, typed("xyz")),
            KeyBatch::new(vec![key(KeyCode::Enter)]),
            KeyBatch::after(
                "Invalid code. Please make sure the full code was copied",
                vec![key(KeyCode::Enter)],
            ),
        ];
        batches.push(KeyBatch::until(
            "the paste prompt again",
            |text| text.contains(PROMPT) && !text.contains("Retrying"),
            typed("abc#xyz1"),
        ));
        batches.push(KeyBatch::after("**c#xyz1", vec![key(KeyCode::Enter)]));
        batches.push(KeyBatch::until(
            "the exchange refused",
            |text| text.contains("OAuth error:") && !text.contains("Invalid code"),
            vec![key(KeyCode::Down)],
        ));
        let played = play_keys(
            harness(ConsoleOAuthMode::Login, None, Arc::default()),
            (120, 40),
            batches,
        );
        let frames = joined(&played.frames);
        assert!(
            frames
                .iter()
                .any(|frame| frame.contains("Opening browser to sign in…")),
            "{frames:#?}"
        );
        let prompt = played.settled[1].to_string();
        assert!(
            prompt.contains("Browser didn't open? Use the url below to sign in"),
            "{prompt}"
        );
        assert!(prompt.contains("c to copy"), "{prompt}");
        assert!(
            prompt.contains("https://claude.com/cai/oauth/authorize?"),
            "{prompt}"
        );
        assert!(
            !frames.iter().any(|frame| frame.contains("abc#xyz1")),
            "the code shows unmasked: {frames:#?}"
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(
            last.contains(&format!(
                "OAuth error: {OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE}"
            )),
            "{last}"
        );
        let body = crate::services::oauth::client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["code"], "abc");
        assert_eq!(
            body["redirect_uri"],
            "https://platform.claude.com/oauth/code/callback"
        );
        let events = oauth_events();
        assert_eq!(
            event_names(&events),
            [
                "tengu_oauth_claudeai_selected",
                "tengu_oauth_flow_start",
                "tengu_oauth_manual_entry",
                "tengu_oauth_auth_code_received",
                "tengu_oauth_token_exchange_error",
                "tengu_oauth_error",
            ]
        );
        assert_eq!(events[3].1, json!({ "automatic": false }));
    }

    /// CC `:149-163`, `:333-339`: a lone `c` in the paste prompt copies the
    /// URL instead of entering it, shows "(Copied!)" and, 2 s later, the hint
    /// again.
    #[test]
    fn a_lone_c_copies_the_url() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        queue_listener_socket();
        let played = play_keys(
            harness(ConsoleOAuthMode::Login, None, Arc::default()),
            (120, 40),
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::Enter)]),
                KeyBatch::after(PROMPT, typed("c")),
                KeyBatch::after("(Copied!)", vec![key(KeyCode::Left)]),
                KeyBatch::until(
                    "the hint again",
                    |text| text.contains("c to copy") && !text.contains("Copied"),
                    vec![key(KeyCode::Left)],
                ),
            ],
        );
        let copied = played.settled[2].to_string();
        let input = copied
            .lines()
            .find(|line| line.contains(PROMPT))
            .unwrap_or_default();
        assert_eq!(input.trim(), PROMPT, "the c stayed in the input: {copied}");
    }

    /// CC `:53-54`, `:64-72`, `:89-96`, `:206-210`, `:549-553`, `:318-323`: a
    /// forced Console login starts at once with the Console URL and shows the
    /// pre-selection; unmounting cleans the service up, closing its listener.
    #[test]
    fn a_forced_console_login_starts_at_once_and_unmounting_closes_the_listener() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        queue_listener_socket();
        let played = play_keys(
            harness(
                ConsoleOAuthMode::Login,
                Some(ForceLoginMethod::Console),
                Arc::default(),
            ),
            (120, 40),
            vec![
                KeyBatch::after("Use the url below to sign in", vec![key(KeyCode::F(2))]),
                KeyBatch::after("unmounted", vec![key(KeyCode::Down)]),
            ],
        );
        let prompt = played.settled[0].to_string();
        assert!(
            prompt.contains("Login method pre-selected: API Usage Billing (Anthropic Console)"),
            "{prompt}"
        );
        assert!(
            prompt.contains("https://platform.claude.com/oauth/authorize?"),
            "{prompt}"
        );
        let events = oauth_events();
        assert_eq!(
            event_names(&events),
            ["tengu_oauth_console_forced", "tengu_oauth_flow_start"]
        );
        assert_eq!(events[1].1, json!({ "loginWithClaudeAi": false }));
        // The flow still waits for a code; the unmount's cleanup closed its
        // listener (the close's synchronous part).
        let service = LAST_OAUTH_SERVICE.lock().unwrap().clone().unwrap();
        let listener = service.listener_for_test().unwrap();
        assert!(listener.is_closed_for_test());
    }

    /// The automatic flow URL the browser was given, the one launch the flow
    /// made (test builds record it instead of starting the browser).
    fn launched_url() -> String {
        let launched = crate::utils::browser::launched_for_test();
        assert_eq!(launched.len(), 1, "{launched:?}");
        launched[0].last().unwrap().to_string_lossy().into_owned()
    }

    /// CC `:195-276`, `:420-495`, `:598-615`, the gate open against the
    /// loopback stand-in: choosing the Claude account opens the browser at
    /// the stand-in's authorization page, the pasted code is exchanged, the
    /// tokens are installed, the organization check (no organization
    /// required, so no request) lets it through and the success shows with
    /// the account's email, which Enter completes with `tengu_oauth_success`.
    #[test]
    fn a_pasted_code_logs_in_and_enter_completes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _write = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        crate::utils::config::clear_global_config_cache_for_testing();
        let authorize_url = crate::constants::oauth::get_oauth_config()
            .unwrap()
            .claude_ai_authorize_url;
        let done = Arc::new(AtomicUsize::new(0));
        let played = play_keys(
            harness(ConsoleOAuthMode::Login, None, Arc::clone(&done)),
            (120, 40),
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::Enter)]),
                KeyBatch::after(PROMPT, typed("pasted-code#state")),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
                KeyBatch::after(
                    "Login successful. Press Enter to continue…",
                    vec![key(KeyCode::Enter)],
                ),
                KeyBatch::after("done=1", vec![key(KeyCode::Down)]),
            ],
        );
        let success = played.settled[3].to_string();
        assert!(
            success.contains("Login successful. Press Enter to continue…"),
            "{success}"
        );
        assert!(
            success.contains("Logged in as fake@example.com"),
            "{success}"
        );
        assert_eq!(done.load(Ordering::SeqCst), 1);
        assert!(
            launched_url().starts_with(&format!("{authorize_url}?")),
            "{authorize_url}"
        );
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect::<Vec<_>>(),
            [
                "POST /v1/oauth/token",
                "GET /api/oauth/profile",
                "GET /api/oauth/claude_cli/roles",
                "GET /api/organization/claude_code_first_token_date",
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["grant_type"], "authorization_code");
        assert_eq!(body["code"], "pasted-code");
        let store = server
            .config_home()
            .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name());
        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(store).unwrap()).unwrap();
        assert_eq!(
            stored["claudeAiOauth"]["accessToken"],
            crate::utils::test_env::FakeOAuthServer::ACCESS_TOKEN
        );
        let events = oauth_events();
        assert!(
            !event_names(&events).contains(&"tengu_oauth_error"),
            "{events:?}"
        );
        let successes = events
            .iter()
            .filter(|(name, _)| name == "tengu_oauth_success")
            .map(|(_, metadata)| metadata.clone())
            .collect::<Vec<_>>();
        assert_eq!(successes, [json!({ "loginWithClaudeAi": true })]);
    }

    /// CC `:205-210`, `:239-242`, `:300-316`, `:346-366`, the gate open
    /// against the loopback stand-in: setup-token exchanges the pasted code
    /// for a year's token, shows it without saving it, and exits on its own
    /// with `tengu_oauth_success`.
    #[test]
    fn setup_token_shows_the_token_the_pasted_code_is_exchanged_for() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        // Writes enabled, so "not saved" is the flow's choice, not a dry run.
        let _write = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let done = Arc::new(AtomicUsize::new(0));
        let played = play_keys(
            harness(ConsoleOAuthMode::SetupToken, None, Arc::clone(&done)),
            (120, 40),
            vec![
                KeyBatch::after(PROMPT, typed("pasted-code#state")),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
                KeyBatch::after(
                    "Your OAuth token (valid for 1 year):",
                    vec![key(KeyCode::Down)],
                ),
                KeyBatch::after("done=1", vec![key(KeyCode::Down)]),
            ],
        );
        let token = played.settled[2].to_string();
        assert!(
            token.contains("✓ Long-lived authentication token created successfully!"),
            "{token}"
        );
        assert!(
            token.contains(crate::utils::test_env::FakeOAuthServer::ACCESS_TOKEN),
            "{token}"
        );
        assert!(!token.contains("Login successful"), "{token}");
        assert_eq!(done.load(Ordering::SeqCst), 1);
        assert!(launched_url().contains("scope=user%3Ainference&"));
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect::<Vec<_>>(),
            ["POST /v1/oauth/token", "GET /api/oauth/profile"]
        );
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["code"], "pasted-code");
        assert_eq!(body["expires_in"], 365 * 24 * 60 * 60);
        // Shown, not saved (CC `:240-241`): the store was never written.
        assert!(
            !server
                .config_home()
                .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name())
                .exists()
        );
        let successes = oauth_events()
            .into_iter()
            .filter(|(name, _)| name == "tengu_oauth_success")
            .map(|(_, metadata)| metadata)
            .collect::<Vec<_>>();
        assert_eq!(successes, [json!({ "loginWithClaudeAi": true })]);
    }

    /// CC `:65-66`, `:77-80`, `:205-210`, `:227-230`: setup-token starts at
    /// once with the inference scope and a year's expiry, and retries into a
    /// new start.
    #[test]
    fn setup_token_asks_for_inference_for_a_year_and_retries_into_a_new_start() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        queue_listener_socket();
        let played = play_keys(
            harness(ConsoleOAuthMode::SetupToken, None, Arc::default()),
            (120, 40),
            vec![
                KeyBatch::after(PROMPT, typed("abc#x")),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
                KeyBatch::after("Press Enter to retry.", vec![key(KeyCode::Enter)]),
                KeyBatch::until(
                    "the second start refused",
                    |text| text.contains("Press Enter to retry.") && !text.contains("Retrying"),
                    vec![key(KeyCode::Down)],
                ),
            ],
        );
        let prompt = played.settled[0].to_string().replace('\n', "");
        assert!(prompt.contains("scope=user%3Ainference&"), "{prompt}");
        let body = crate::services::oauth::client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["expires_in"], 365 * 24 * 60 * 60);
        let events = oauth_events();
        let starts = events
            .iter()
            .filter(|(name, _)| name == "tengu_oauth_flow_start")
            .map(|(_, metadata)| metadata.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            starts,
            [
                json!({ "loginWithClaudeAi": true }),
                json!({ "loginWithClaudeAi": true })
            ]
        );
    }

    /// CC `:106-117`, `:598-615`: a login that succeeded shows CC's
    /// continue line, and Enter logs `tengu_oauth_success` and calls onDone
    /// once. The closed gate keeps the flow from succeeding, so the success
    /// is sent to the screen as the flow would send it.
    #[test]
    fn a_successful_login_continues_on_enter() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let played = play_keys(
            injecting_harness(
                ConsoleOAuthMode::Login,
                OAuthStatus::Success { token: None },
            ),
            (120, 40),
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::F(3))]),
                KeyBatch::after(
                    "Login successful. Press Enter to continue…",
                    vec![key(KeyCode::Enter)],
                ),
                KeyBatch::after("done=1", vec![key(KeyCode::Enter)]),
            ],
        );
        let last = played.settled.last().unwrap().to_string();
        assert!(
            last.contains("done=2"),
            "Enter stays bound in success: {last}"
        );
        let successes = oauth_events()
            .into_iter()
            .filter(|(name, _)| name == "tengu_oauth_success")
            .map(|(_, metadata)| metadata)
            .collect::<Vec<_>>();
        assert_eq!(
            successes,
            [
                json!({ "loginWithClaudeAi": false }),
                json!({ "loginWithClaudeAi": false })
            ]
        );
    }

    /// CC `:239-242`, `:300-316`, `:346-366`, `:601`: a setup-token success
    /// shows the token without the continue line, and onDone runs on its own
    /// 500 ms later with `tengu_oauth_success`; Enter is not bound there.
    #[test]
    fn a_setup_token_success_shows_the_token_and_exits_on_its_own() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        // The flow waits on this socket for a code, so it sends nothing more.
        queue_listener_socket();
        let played = play_keys(
            injecting_harness(
                ConsoleOAuthMode::SetupToken,
                OAuthStatus::Success {
                    token: Some("sk-ant-oat01-test-token".to_string()),
                },
            ),
            (120, 40),
            vec![
                KeyBatch::after("Opening browser to sign in…", vec![key(KeyCode::F(3))]),
                KeyBatch::after(
                    "Your OAuth token (valid for 1 year):",
                    vec![key(KeyCode::Down)],
                ),
                KeyBatch::after("done=1", vec![key(KeyCode::Enter)]),
            ],
        );
        let token = played.settled[1].to_string();
        assert!(
            token.contains("✓ Long-lived authentication token created successfully!"),
            "{token}"
        );
        assert!(token.contains("sk-ant-oat01-test-token"), "{token}");
        assert!(!token.contains("Login successful"), "{token}");
        let last = played.settled.last().unwrap().to_string();
        assert!(last.contains("done=1"), "{last}");
        let successes = oauth_events()
            .into_iter()
            .filter(|(name, _)| name == "tengu_oauth_success")
            .map(|(_, metadata)| metadata)
            .collect::<Vec<_>>();
        assert_eq!(successes, [json!({ "loginWithClaudeAi": true })]);
    }

    #[test]
    fn the_initial_status_follows_the_mode_and_the_forced_method() {
        assert_eq!(
            initial_status(ConsoleOAuthMode::Login, None),
            OAuthStatus::Idle
        );
        assert_eq!(
            initial_status(ConsoleOAuthMode::Login, Some(ForceLoginMethod::Console)),
            OAuthStatus::ReadyToStart
        );
        assert_eq!(
            initial_status(ConsoleOAuthMode::SetupToken, None),
            OAuthStatus::ReadyToStart
        );
        assert_eq!(
            ForceLoginMethod::from_setting("claudeai"),
            Some(ForceLoginMethod::ClaudeAi)
        );
        assert_eq!(
            ForceLoginMethod::from_setting("console"),
            Some(ForceLoginMethod::Console)
        );
        assert_eq!(ForceLoginMethod::from_setting("other"), None);
    }

    fn render_message(props: OAuthStatusMessageProps) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                OAuthStatusMessage(
                    oauth_status: props.oauth_status,
                    mode: props.mode,
                )
            }
        }
        .render(Some(120))
        .to_string()
    }

    /// CC `:581-633`: the states the flow cannot reach with the gate closed.
    #[test]
    fn the_status_message_renders_cc_copy_for_each_state() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        assert!(
            render_message(OAuthStatusMessageProps {
                oauth_status: OAuthStatus::CreatingApiKey,
                ..Default::default()
            })
            .contains("Creating API key for Claude Code…")
        );
        let success = render_message(OAuthStatusMessageProps {
            oauth_status: OAuthStatus::Success { token: None },
            ..Default::default()
        });
        assert!(
            success.contains("Login successful. Press Enter to continue…"),
            "{success}"
        );
        let setup_token = render_message(OAuthStatusMessageProps {
            oauth_status: OAuthStatus::Success {
                token: Some("sk-ant-oat01-token".to_string()),
            },
            mode: ConsoleOAuthMode::SetupToken,
            ..Default::default()
        });
        assert!(!setup_token.contains("Login successful"), "{setup_token}");
        let error = render_message(OAuthStatusMessageProps {
            oauth_status: OAuthStatus::Error {
                message: "boom".to_string(),
                to_retry: None,
            },
            ..Default::default()
        });
        assert!(error.contains("OAuth error: boom"), "{error}");
        assert!(!error.contains("to retry"), "{error}");
        assert_eq!(
            render_message(OAuthStatusMessageProps {
                oauth_status: OAuthStatus::ReadyToStart,
                ..Default::default()
            })
            .trim(),
            ""
        );
    }
}
