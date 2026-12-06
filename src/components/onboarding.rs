//! Maps to: CC `components/Onboarding.tsx`.
//!
//! The onboarding shell: CC's step ordering, the WelcomeV2 header and the
//! steps themselves, with the setup start and each step reached logged as
//! CC logs them. Each step owns its keys, as in CC: the theme step's
//! ThemePicker, the api-key step's `ApproveApiKey` (which records the answer
//! in `customApiKeyResponses`), the OAuth step's `ConsoleOAuthFlow` (behind
//! CC's `SkippableStep`) and the terminal-setup step's Select; Onboarding's
//! own confirm:yes / confirm:no bindings sit in a carrier ahead of the step.
//! The preflight step shows `PreflightStep` checking without running its
//! checks; Enter/Tab/Esc move past it, and the keys the OAuth step leaves
//! untaken move past that (an offset, noted at the key handler). Terminal
//! setup runs the canonical `terminalSetup` installer.

use crate::commands::terminal_setup::terminal_setup::{
    setup_terminal, should_offer_terminal_setup,
};
use crate::components::approve_api_key::ApproveApiKey;
use crate::components::console_oauth_flow::ConsoleOAuthFlow;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectLayout, SelectOptionData, UseSelectInputOptions,
    UseSelectStateProps, use_select_input, use_select_state,
};
use crate::components::design_system::theme_provider::use_theme;
use crate::components::logo_v2::welcome_v2::WelcomeV2;
use crate::components::press_enter_to_continue::PressEnterToContinue;
use crate::components::theme_picker::ThemePicker;
use crate::components::ui::{OrderedList, OrderedListItem};
use crate::constants::product;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::{
    ExitState, use_exit_on_ctrl_cd_with_keybindings,
};
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::services::analytics::log_event;
use crate::utils::auth::is_anthropic_auth_enabled;
use crate::utils::auth_portable::normalize_api_key_for_config;
use crate::utils::config::{CustomApiKeyStatus, get_custom_api_key_status};
use crate::utils::env;
use crate::utils::env_utils::is_running_on_homespace;
use crate::utils::log::{LogError, log_error};
use crate::utils::preflight_checks::PreflightStep;
use crate::utils::process_env::{self, JsTruthy};
use crate::utils::process_runtime::runtime_handle_for_detached_work;
use crate::utils::theme::{Theme, ThemeSetting};
use iocraft::prelude::*;
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnboardingStepId {
    Preflight,
    Theme,
    ApiKey,
    OAuth,
    Security,
    TerminalSetup,
}

impl OnboardingStepId {
    /// CC's step `id`s (`Onboarding.tsx:150-230`).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Preflight => "preflight",
            Self::Theme => "theme",
            Self::ApiKey => "api-key",
            Self::OAuth => "oauth",
            Self::Security => "security",
            Self::TerminalSetup => "terminal-setup",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OnboardingFlowConfig {
    pub oauth_enabled: bool,
    pub api_key_needing_approval: Option<String>,
    pub offer_terminal_setup: bool,
}

/// Maps to: CC `components/Onboarding.tsx:150-230` step construction. The
/// OAuth step is there whenever OAuth is on; a skipped one is its
/// `SkippableStep` moving on.
pub(crate) fn onboarding_step_ids(config: &OnboardingFlowConfig) -> Vec<OnboardingStepId> {
    let mut steps = Vec::new();
    if config.oauth_enabled {
        steps.push(OnboardingStepId::Preflight);
    }
    steps.push(OnboardingStepId::Theme);
    if config.api_key_needing_approval.is_some() {
        steps.push(OnboardingStepId::ApiKey);
    }
    if config.oauth_enabled {
        steps.push(OnboardingStepId::OAuth);
    }
    steps.push(OnboardingStepId::Security);
    if config.offer_terminal_setup {
        steps.push(OnboardingStepId::TerminalSetup);
    }
    steps
}

pub(crate) fn terminal_setup_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Yes, use recommended settings".to_string(),
            value: "install".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "No, maybe later with /terminal-setup".to_string(),
            value: "no".to_string(),
            ..SelectOptionData::default()
        },
    ]
}

pub(crate) fn terminal_setup_recommended_settings(terminal: &str) -> &'static str {
    if terminal == "Apple_Terminal" {
        "Option+Enter for newlines and visual bell"
    } else {
        "Shift+Enter for newlines"
    }
}

/// Maps to: CC `components/Onboarding.tsx:41-43` `Props`.
#[derive(Default, Props)]
pub(crate) struct OnboardingProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/Onboarding.tsx`:45-281 `Onboarding(...)`.
#[component]
pub(crate) fn Onboarding<'a>(
    props: &mut OnboardingProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // CC :46.
    let mut current_step_index = hooks.use_state(|| 0usize);
    // CC :47.
    let skip_oauth = hooks.use_state(|| false);
    // CC :48 `useState(() => isAnthropicAuthEnabled())`.
    let oauth_enabled = hooks.use_state(is_anthropic_auth_enabled).get();
    // CC Onboarding.tsx:49 `const [theme, setTheme] = useTheme()`.
    let (theme_name, theme_control) = use_theme(&hooks);

    // CC :51-55.
    hooks.use_effect(
        move || {
            log_event(
                "tengu_began_setup",
                json!({ "oauthEnabled": oauth_enabled }),
            )
        },
        oauth_enabled,
    );

    // CC :128-141 `apiKeyNeedingApproval`, a `useMemo` with no dependencies:
    // the key the session started with, unchanged by the answer to it. On
    // homespace, ANTHROPIC_API_KEY is kept for child processes but ignored
    // by Claude Code itself.
    let api_key_needing_approval = hooks.use_memo(
        || {
            let api_key = process_env::var("ANTHROPIC_API_KEY").truthy()?;
            if is_running_on_homespace() {
                return None;
            }
            let truncated = normalize_api_key_for_config(&api_key);
            (get_custom_api_key_status(&truncated) == CustomApiKeyStatus::New).then_some(truncated)
        },
        (),
    );
    // CC :192 `env.terminal`.
    let terminal_name = env::get()
        .terminal
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    // CC calls `onDone()` from `goToNextStep`; this component's `on_done`
    // cannot be held by the step callbacks, so they set this and the next
    // render calls it.
    let mut should_done = hooks.use_state(|| false);
    // CC :77 `exitState`, relayed from `OnboardingExitBinding`.
    let exit_state = hooks.use_state(ExitState::default);

    let config = OnboardingFlowConfig {
        oauth_enabled,
        api_key_needing_approval: api_key_needing_approval.clone(),
        // CC :181 `shouldOfferTerminalSetup()`, read on each render.
        offer_terminal_setup: should_offer_terminal_setup(),
    };
    let steps = onboarding_step_ids(&config);
    let bounded_index = current_step_index.get().min(steps.len().saturating_sub(1));
    if current_step_index.get() != bounded_index {
        current_step_index.set(bounded_index);
    }
    let current_step = steps.get(bounded_index).copied();
    // CC :57-70 `goToNextStep`. Like CC's, each render's closure holds that
    // render's step index, so a second call from one step lands on the
    // same next step.
    let go_to_next_step = {
        let step_count = steps.len();
        let next_step = steps.get(bounded_index + 1).copied();
        move || {
            let (mut current_step_index, mut should_done) = (current_step_index, should_done);
            if bounded_index + 1 < step_count {
                current_step_index.set(bounded_index + 1);
                log_event(
                    "tengu_onboarding_step",
                    json!({
                        "oauthEnabled": oauth_enabled,
                        "stepId": next_step.map(OnboardingStepId::as_str),
                    }),
                );
            } else {
                should_done.set(true);
            }
        }
    };
    // CC :72-75 `handleThemeSelection`.
    let handle_theme_selection = {
        let theme_control = theme_control.clone();
        move |setting: ThemeSetting| {
            theme_control.set_theme_setting(setting);
            go_to_next_step();
        }
    };
    // CC :143-148 `handleApiKeyDone`: an approved key skips OAuth, then
    // `goToNextStep()` lands on the OAuth step, whose `SkippableStep`
    // moves on again.
    let handle_api_key_done = move |approved: bool| {
        if approved {
            let mut skip_oauth = skip_oauth;
            skip_oauth.set(true);
        }
        go_to_next_step();
    };

    // Maps to: CC Onboarding.tsx:207-216, Select onChange's
    // setupTerminal(theme).catch(...).finally(goToNextStep), the
    // `goToNextStep` of the render that chose to install.
    // A3/A6: dropping the UI waiter does not cancel the installation promise.
    let install_terminal = hooks.use_async_handler({
        move |()| async move {
            if let Some(runtime) = runtime_handle_for_detached_work() {
                let _ = runtime
                    .spawn(async move { setup_terminal(theme_name).await })
                    .await;
            } else {
                log_error(LogError::new(
                    "Process runtime unavailable for terminal setup",
                ));
            }
            go_to_next_step();
        }
    });

    if should_done.get() {
        should_done.set(false);
        (props.on_done)(());
    }

    // @cometix offset: CC's preflight and OAuth steps take no keys in
    // Onboarding (Onboarding.tsx:126, 168-177, 248-266); preflight moves on
    // once its checks pass and OAuth once the login completes. Here the
    // keys below move on through `goToNextStep`, so onboarding can be
    // walked without running the checks or logging in: Enter/Tab/Esc on
    // preflight, which takes no keys; on the OAuth step only those its
    // login-method Select leaves (Tab, Esc), as children see keys first and
    // the Select takes Enter, as CC's does. Kept until its removal is asked
    // for, which restores CC's.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event.event() else {
            return;
        };
        if *kind != KeyEventKind::Release
            && matches!(
                current_step,
                Some(OnboardingStepId::Preflight | OnboardingStepId::OAuth)
            )
            && matches!(code, KeyCode::Enter | KeyCode::Tab | KeyCode::Esc)
        {
            go_to_next_step();
            event.stop_propagation();
        }
    });

    let body = match current_step {
        Some(OnboardingStepId::Preflight) => render_preflight_step(theme),
        Some(OnboardingStepId::Theme) => render_theme_step(handle_theme_selection),
        Some(OnboardingStepId::ApiKey) => render_api_key_step(
            api_key_needing_approval.as_deref().unwrap_or_default(),
            handle_api_key_done,
        ),
        Some(OnboardingStepId::OAuth) => render_oauth_step(skip_oauth.get(), go_to_next_step),
        Some(OnboardingStepId::Security) => render_security_step(theme),
        Some(OnboardingStepId::TerminalSetup) => render_terminal_setup_step(
            theme,
            &terminal_name,
            install_terminal,
            go_to_next_step,
            exit_state.get().pending,
            exit_state.get().key_name,
        ),
        None => element! { Fragment }.into_any(),
    };

    // CC :273-277.
    let exit_notice = exit_state.get().pending.then(|| {
        format!(
            "Press {} again to exit",
            exit_state.get().key_name.unwrap_or("Ctrl-C")
        )
    });

    element! {
        View(flex_direction: FlexDirection::Column) {
            OnboardingExitBinding(exit_state: Some(exit_state))
            OnboardingStepBindings(
                current_step,
                // CC :236-246: continuing from the last step is `onDone()`,
                // which `goToNextStep()` also is there.
                handle_security_continue: Handler::from(move |()| go_to_next_step()),
                handle_terminal_setup_skip: Handler::from(move |()| go_to_next_step()),
            )
            WelcomeV2(
                theme_name: Some(theme_name),
                version: Some(product::VERSION.to_string()),
                apple_terminal: Some(terminal_name == "Apple_Terminal"),
            )
            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                #(body)
                #(exit_notice.map(|notice| element! {
                    View(padding: 1u32) {
                        Text(content: notice, color: theme.inactive)
                    }
                }))
            }
        }
    }
}

#[derive(Default, Props)]
struct OnboardingExitBindingProps {
    exit_state: Option<State<ExitState>>,
}

/// Native placement carrier for CC `Onboarding.tsx:77`
/// `useExitOnCtrlCDWithKeybindings()`, like Settings' `SettingsExitBinding`:
/// a zero-size first child, so the hook sees Ctrl+C/Ctrl+D before a step's
/// ThemePicker (whose own exit is a no-op), as CC's listener order gives it
/// whenever Onboarding mounted before the picker (the OAuth preflight step
/// comes first). Without OAuth CC mounts the picker in the same commit, and
/// its child-first effects let the picker's no-op take the keys; the port
/// keeps Onboarding's exit there too. The state goes back to Onboarding for
/// its "again to exit" lines.
#[component]
fn OnboardingExitBinding(
    props: &OnboardingExitBindingProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    if let Some(mut target) = props.exit_state {
        if target.get() != state {
            target.set(state);
        }
    }
    element! { View(width: 0u32, height: 0u32) }
}

#[derive(Default, Props)]
struct OnboardingStepBindingsProps {
    current_step: Option<OnboardingStepId>,
    /// CC `handleSecurityContinue`.
    handle_security_continue: Handler<()>,
    /// CC `handleTerminalSetupSkip`.
    handle_terminal_setup_skip: Handler<()>,
}

/// Native placement carrier for CC `Onboarding.tsx:234-266`
/// `handleSecurityContinue` / `handleTerminalSetupSkip` and their
/// `useKeybindings`. CC registers them when Onboarding mounts, before the
/// security and terminal-setup steps mount their content, so confirm:no
/// takes Esc and n ahead of the terminal-setup Select's cancel. A zero-size
/// child ahead of the step keeps that order.
#[component]
fn OnboardingStepBindings(
    props: &OnboardingStepBindingsProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let current_step = props.current_step;
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // CC :248-256.
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        ContextName::Confirmation,
        move || current_step == Some(OnboardingStepId::Security),
        {
            let handle_security_continue = props.handle_security_continue.clone();
            move || {
                handle_security_continue(());
                true
            }
        },
    );
    // CC :258-266.
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        ContextName::Confirmation,
        move || current_step == Some(OnboardingStepId::TerminalSetup),
        {
            let handle_terminal_setup_skip = props.handle_terminal_setup_skip.clone();
            move || {
                handle_terminal_setup_skip(());
                true
            }
        },
    );
    element! { View(width: 0u32, height: 0u32) }
}

/// Maps to: CC `Onboarding.tsx:80-90` `themeStep`.
fn render_theme_step(
    handle_theme_selection: impl FnMut(ThemeSetting) + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! {
        View(margin_left: 1u32, margin_right: 1u32) {
            ThemePicker(
                on_theme_select: handle_theme_selection,
                show_intro_text: true,
                help_text: "To change this later, run /theme".to_string(),
                hide_esc_to_cancel: true,
                skip_exit_handling: true,
            )
        }
    }
    .into_any()
}

/// Maps to: CC `Onboarding.tsx:92-124` `securityStep`; `<Text dimColor>`
/// is the theme's `inactive` colour.
fn render_security_step(theme: Theme) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_left: 1u32) {
            Text(content: "Security notes:".to_string(), weight: Weight::Bold)
            View(flex_direction: FlexDirection::Column, width: 70u32) {
                OrderedList() {
                    OrderedListItem() {
                        Text(content: "Claude can make mistakes".to_string())
                        Text(content: "You should always review Claude's responses, especially when\nrunning code.\n".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                    OrderedListItem() {
                        Text(content: "Due to prompt injection risks, only use it with code you trust".to_string())
                        Text(content: "For more details see:\nhttps://code.claude.com/docs/en/security".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                }
            }
            PressEnterToContinue()
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct TerminalSetupSelectProps<'a> {
    /// CC `onChange(value)`.
    on_change: HandlerMut<'a, String>,
    /// CC `onCancel`.
    on_cancel: HandlerMut<'a, ()>,
}

/// L1 (inline Select state carrier, PORTING.md): CC writes this Select
/// inline in the terminal-setup step (Onboarding.tsx:196-218), so it mounts
/// only while that step shows; the port's Select only renders, and its
/// state lives here in its place. An accept and a cancel in one poll are
/// reported in the order they arrived.
#[component]
fn TerminalSetupSelect<'a>(
    props: &mut TerminalSetupSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = terminal_setup_options();
    // No default value, no focus value: the default five-row viewport,
    // focus on the first option.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            values: options.iter().map(|option| option.value.clone()).collect(),
            visible_option_count: Some(5),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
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
    // Both are taken every render; an accept that arrived after a cancel
    // comes on the next one, in CC's order.
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled();
    if let Some(value) = accepted {
        (props.on_change)(value);
    }
    if cancelled {
        (props.on_cancel)(());
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            is_disabled: false,
            hide_indexes: false,
            visible_option_count: navigation.visible_option_count,
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            // CC select:accept commits the focused option, and the compact
            // layout ticks it while the install runs.
            selected_value: state.committed_value(),
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::Compact,
        )
    }
}

/// Maps to: CC `Onboarding.tsx:181-230`.
fn render_terminal_setup_step(
    theme: Theme,
    terminal_name: &str,
    install_terminal: Handler<()>,
    go_to_next_step: impl Fn() + Copy + Send + Sync + 'static,
    exit_pending: bool,
    exit_key_name: Option<&str>,
) -> AnyElement<'static> {
    let footer = if exit_pending {
        format!(
            "Press {} again to exit",
            exit_key_name
                .filter(|value| !value.is_empty())
                .unwrap_or("Ctrl-C")
        )
    } else {
        "Enter to confirm · Esc to skip".to_string()
    };

    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_left: 1u32) {
            Text(content: "Use Claude Code's terminal setup?".to_string(), weight: Weight::Bold)
            View(flex_direction: FlexDirection::Column, width: 70u32, row_gap: 1u32) {
                Text(
                    content: format!(
                        "For the optimal coding experience, enable the recommended settings\nfor your terminal: {}",
                        terminal_setup_recommended_settings(terminal_name),
                    ),
                    wrap: TextWrap::Wrap,
                )
                // CC :207-217.
                TerminalSetupSelect(
                    on_change: move |value: String| {
                        if value == "install" {
                            install_terminal(());
                        } else {
                            go_to_next_step();
                        }
                    },
                    on_cancel: move |_| go_to_next_step(),
                )
                // CC :219 `<Text dimColor>`.
                Text(content: footer, color: theme.inactive)
            }
        }
    }
    .into_any()
}

fn render_preflight_step(_theme: Theme) -> AnyElement<'static> {
    element! {
        PreflightStep(
            result: None,
            is_checking: true,
            show_spinner: true,
        )
    }
    .into_any()
}

/// Maps to: CC `Onboarding.tsx:156-165`.
fn render_api_key_step(
    custom_api_key_truncated: &str,
    handle_api_key_done: impl FnMut(bool) + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! {
        ApproveApiKey(
            custom_api_key_truncated: custom_api_key_truncated.to_string(),
            on_done: handle_api_key_done,
        )
    }
    .into_any()
}

/// Maps to: CC `Onboarding.tsx:168-177`.
fn render_oauth_step(
    skip: bool,
    go_to_next_step: impl Fn() + Copy + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! {
        SkippableStep(skip, on_skip: Handler::from(move |()| go_to_next_step())) {
            ConsoleOAuthFlow(on_done: move |()| go_to_next_step())
        }
    }
    .into_any()
}

#[derive(Default, Props)]
pub(crate) struct SkippableStepProps<'a> {
    pub skip: bool,
    /// CC `onSkip`.
    pub on_skip: Handler<()>,
    pub children: Vec<AnyElement<'a>>,
}

/// Maps to: CC `components/Onboarding.tsx:283-301` `SkippableStep`. CC's
/// effect depends on `[skip, onSkip]`, `onSkip` being a new `goToNextStep`
/// each render; this one runs when `skip` changes. A step mounted skipped
/// calls `onSkip` once from its first render in both, and is gone with the
/// step that call moves to.
#[component]
pub(crate) fn SkippableStep<'a>(
    props: &mut SkippableStepProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'a>> {
    let skip = props.skip;
    let on_skip = props.on_skip.clone();
    hooks.use_effect(
        move || {
            if skip {
                on_skip(());
            }
        },
        skip,
    );
    element! {
        Fragment {
            #(props.children.iter_mut().filter(|_| !skip))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::state::{get_is_interactive, set_is_interactive};
    use crate::components::design_system::theme_provider::{ThemeProvider, ThemeSaveHandler};
    use crate::keybindings::default_bindings::default_bindings;
    use crate::keybindings::keybinding_provider_setup::use_keybinding_setup;
    use crate::keybindings::parser::parse_chord;
    use crate::keybindings::types::ParsedBinding;
    use crate::services::analytics::queued_events_for_test;
    use crate::state::app_state::{AppStateProvider, ProviderChildren};
    use crate::utils::build_profile::build_audience;
    use crate::utils::config::{
        CustomApiKeyResponses, GlobalConfig, clear_global_config_cache_for_testing,
        load_global_config, replace_test_global_config,
    };
    use crate::utils::race;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use crate::utils::test_render::{KeyBatch, Played, SCRIPT_EXIT_KEY, ScriptExit, play_keys};
    use crate::utils::theme::{self, ThemeName};
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// The environment the onboarding reads its steps from (CC
    /// `Onboarding.tsx:48`, `:128-141`, `:181`): OAuth off (an external auth
    /// token, `isAnthropicAuthEnabled`) unless `oauth`, no API key to
    /// approve, and `env.terminal` the `program` given (terminal setup is
    /// offered in `alacritty`, not in `WezTerm`). The other variables
    /// `isAnthropicAuthEnabled` and the key's source read are removed, so
    /// the host's own setup does not decide the steps. Set before anything
    /// reads `env`, which takes its value once, as CC's import-time `env`
    /// does.
    fn onboarding_env(oauth: bool, program: &'static str) -> Vec<EnvVarGuard> {
        vec![
            if oauth {
                EnvVarGuard::unset("ANTHROPIC_AUTH_TOKEN")
            } else {
                EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "test-token")
            },
            EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"),
            EnvVarGuard::unset("CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR"),
            EnvVarGuard::unset("ANTHROPIC_UNIX_SOCKET"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::unset("CLAUDE_CODE_REMOTE"),
            EnvVarGuard::unset("CLAUDE_CODE_ENTRYPOINT"),
            EnvVarGuard::unset("CI"),
            EnvVarGuard::unset("NODE_ENV"),
            EnvVarGuard::unset("COO_RUNNING_ON_HOMESPACE"),
            EnvVarGuard::set("TERM", "xterm-256color"),
            EnvVarGuard::set("TERM_PROGRAM", program),
            EnvVarGuard::unset("CURSOR_TRACE_ID"),
            EnvVarGuard::unset("VSCODE_GIT_ASKPASS_MAIN"),
            // A host IDE's bundle ID would be detected before TERM_PROGRAM.
            EnvVarGuard::unset("__CFBundleIdentifier"),
            EnvVarGuard::unset("VisualStudioVersion"),
            EnvVarGuard::unset("TERMINAL_EMULATOR"),
        ]
    }

    fn render_onboarding_text() -> String {
        // Onboarding renders inside its setup dialog's AppStateProvider
        // (interactiveHelpers.tsx:127, `interactive_helpers::SetupScreensHost`).
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                AppStateProvider(
                    children: ProviderChildren::new(move || element! {
                        Onboarding
                    }.into_any()),
                )
            }
        }
        .render(Some(120))
        .to_string()
    }

    #[derive(Default, Props)]
    struct StepHarnessProps {
        /// Unbinds Esc in the Confirmation context.
        unbind_confirmation_escape: bool,
        /// Draws a [`ThemeEcho`] below Onboarding.
        theme_echo: bool,
        /// Counts Onboarding's `onDone` calls.
        dones: Arc<Mutex<usize>>,
    }

    /// Draws the theme provider's saved setting and the theme in use.
    #[component]
    fn ThemeEcho(hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let (current, value) = use_theme(&hooks);
        element! {
            Text(content: format!(
                "provider setting={} current={}",
                value.theme_setting().setting_value(),
                current.setting_value(),
            ))
        }
    }

    /// Onboarding from its first step, under the keybinding runtime and
    /// theme it mounts with and its setup dialog's AppStateProvider
    /// (interactiveHelpers.tsx:127). Its steps are what [`onboarding_env`]
    /// set.
    #[component]
    fn StepHarness(props: &StepHarnessProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let unbind_confirmation_escape = props.unbind_confirmation_escape;
        let runtime = hooks.use_const(|| {
            let mut bindings = default_bindings();
            if unbind_confirmation_escape {
                bindings.push(ParsedBinding {
                    chord: parse_chord("escape"),
                    action: None,
                    context: ContextName::Confirmation,
                });
            }
            KeybindingRuntime::new(bindings)
        });
        let runtime = use_keybinding_setup(&mut hooks, runtime);
        let theme_echo = props.theme_echo;
        let dones = Arc::clone(&props.dones);
        element! {
            ContextProvider(value: Context::owned(runtime)) {
                ThemeProvider(
                    initial_state: Some(ThemeSetting::Named(ThemeName::Dark)),
                    on_theme_save: Some(Arc::new(|_| {}) as ThemeSaveHandler),
                ) {
                    AppStateProvider(
                        children: ProviderChildren::new(move || {
                            let dones = Arc::clone(&dones);
                            element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Onboarding(on_done: move |_| *dones.lock().unwrap() += 1)
                                    #(theme_echo.then(|| element! { ThemeEcho }))
                                }
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
    }

    /// Plays `batches` on a [`StepHarness`]; returns the frames and the
    /// `onDone` calls, counted to the end of the run.
    fn play_onboarding(
        unbind_confirmation_escape: bool,
        theme_echo: bool,
        batches: Vec<KeyBatch>,
    ) -> (Played, usize) {
        let dones = Arc::new(Mutex::new(0usize));
        let app = element! {
            StepHarness(
                unbind_confirmation_escape,
                theme_echo,
                dones: Arc::clone(&dones),
            )
        }
        .into_any();
        let played = play_keys(app, (120, 40), batches);
        let dones = *dones.lock().unwrap();
        (played, dones)
    }

    /// `count` Enters, a frame between them.
    fn enters(count: usize) -> Vec<KeyBatch> {
        KeyBatch::each(vec![key(KeyCode::Enter); count])
    }

    fn last_settled(played: &Played) -> String {
        played.settled.last().unwrap().to_string()
    }

    /// The `tengu_began_setup` and `tengu_onboarding_step` events logged.
    fn onboarding_events() -> Vec<(String, serde_json::Value)> {
        queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_began_setup" || name == "tengu_onboarding_step")
            .collect()
    }

    fn step_event(oauth_enabled: bool, step_id: &str) -> (String, serde_json::Value) {
        (
            "tengu_onboarding_step".to_string(),
            json!({ "oauthEnabled": oauth_enabled, "stepId": step_id }),
        )
    }

    #[test]
    fn onboarding_step_ids_match_official_order_and_gates() {
        assert_eq!(
            onboarding_step_ids(&OnboardingFlowConfig::default()),
            vec![OnboardingStepId::Theme, OnboardingStepId::Security]
        );
        assert_eq!(
            onboarding_step_ids(&OnboardingFlowConfig {
                oauth_enabled: true,
                api_key_needing_approval: Some("abc".to_string()),
                offer_terminal_setup: true,
            })
            .into_iter()
            .map(OnboardingStepId::as_str)
            .collect::<Vec<_>>(),
            vec![
                "preflight",
                "theme",
                "api-key",
                "oauth",
                "security",
                "terminal-setup",
            ]
        );
        assert_eq!(
            onboarding_step_ids(&OnboardingFlowConfig {
                oauth_enabled: true,
                api_key_needing_approval: None,
                offer_terminal_setup: false,
            }),
            vec![
                OnboardingStepId::Preflight,
                OnboardingStepId::Theme,
                OnboardingStepId::OAuth,
                OnboardingStepId::Security,
            ]
        );
    }

    #[test]
    fn onboarding_security_step_renders_welcome_security_notes_and_continue() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "WezTerm");
        // The theme step's Enter picks the focused theme (CC :72-75).
        let (played, _) = play_onboarding(false, false, enters(1));
        let text = last_settled(&played);

        assert!(text.contains("Welcome to Claude Code"), "canvas=\n{text}");
        assert!(text.contains("Security notes:"), "canvas=\n{text}");
        assert!(text.contains("Claude can make mistakes"), "canvas=\n{text}");
        assert!(
            text.contains("Due to prompt injection risks, only use it with code you trust"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("https://code.claude.com/docs/en/security"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Press Enter to continue…"), "canvas=\n{text}");
    }

    #[test]
    fn onboarding_theme_step_saves_the_theme_and_moves_to_the_next_step() {
        // CC Onboarding.tsx:72-75 `handleThemeSelection`: `setTheme`, then
        // `goToNextStep` (Theme → Security by default). Down previews the
        // next theme; Enter saves it. Without OAuth the theme step comes
        // first.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "WezTerm");
        let (played, _) = play_onboarding(
            false,
            true,
            KeyBatch::each(vec![key(KeyCode::Down), key(KeyCode::Enter)]),
        );
        let previewed = played.settled[1].to_string();
        assert!(
            previewed.contains("provider setting=dark current=light"),
            "{previewed}"
        );
        let saved = played.settled[2].to_string();
        assert!(
            saved.contains("provider setting=light current=light"),
            "{saved}"
        );
        assert!(saved.contains("Security notes:"), "{saved}");
    }

    /// The key the api-key tests start with.
    const API_KEY: &str = "sk-ant-test-abcdefghijklmnopqrst";
    /// Its last 20 characters, the form the config records it in.
    const API_KEY_TRUNCATED: &str = "abcdefghijklmnopqrst";

    /// With OAuth on, [`API_KEY`] new and terminal setup offered (preflight,
    /// theme, api-key, oauth, security, terminal-setup), Enter passes
    /// preflight (the offset) and the theme, a frame between them, then
    /// `answer` goes to the api-key step. The caller sets
    /// [`onboarding_env`]`(true, "alacritty")` and [`ApiKeySession`].
    fn answer_api_key(answer: Vec<KeyBatch>) -> Played {
        let mut batches = enters(2);
        batches.extend(answer);
        play_onboarding(false, false, batches).0
    }

    /// [`API_KEY`] in the environment of an interactive session, where an
    /// unapproved key is not an external key, so OAuth stays on (CC
    /// `getAnthropicApiKeyWithSource`).
    struct ApiKeySession {
        _key: EnvVarGuard,
        previous_interactive: bool,
    }

    impl ApiKeySession {
        fn new() -> Self {
            let previous_interactive = get_is_interactive();
            set_is_interactive(true);
            Self {
                _key: EnvVarGuard::set("ANTHROPIC_API_KEY", API_KEY),
                previous_interactive,
            }
        }
    }

    impl Drop for ApiKeySession {
        fn drop(&mut self) {
            set_is_interactive(self.previous_interactive);
        }
    }

    #[test]
    fn onboarding_api_key_answer_skips_oauth_only_when_approved() {
        // CC Onboarding.tsx:143-148 `handleApiKeyDone`: approving skips the
        // OAuth step; rejecting goes on to it. The dialog owns its keys and
        // opens on "No". Terminal setup follows security, so a second step
        // would show. Writes stay off: the answer's config save is a dry
        // run here.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(true, "alacritty");
        let _session = ApiKeySession::new();
        let _no_write = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        let approved = last_settled(&answer_api_key(KeyBatch::each(vec![
            key(KeyCode::Up),
            key(KeyCode::Enter),
        ])));
        assert!(approved.contains("Security notes:"), "{approved}");
        let rejected = last_settled(&answer_api_key(KeyBatch::each(vec![key(KeyCode::Enter)])));
        assert!(rejected.contains("Select login method:"), "{rejected}");
        // An answer and Esc in one read are one answer, one step.
        let rejected = last_settled(&answer_api_key(KeyBatch::all_at_once(vec![
            key(KeyCode::Enter),
            key(KeyCode::Esc),
        ])));
        assert!(rejected.contains("Select login method:"), "{rejected}");
        let mut answer = KeyBatch::each(vec![key(KeyCode::Up)]);
        answer.push(KeyBatch::new(vec![key(KeyCode::Enter), key(KeyCode::Esc)]));
        let approved = last_settled(&answer_api_key(answer));
        assert!(approved.contains("Security notes:"), "{approved}");
    }

    #[test]
    fn onboarding_logs_the_skipped_oauth_step_and_the_one_after_it() {
        // CC :51-70 and :283-301: with OAuth on, approving the key moves to
        // the OAuth step, logged, whose SkippableStep moves on, logged again,
        // rendering nothing (`return null`) in between.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(true, "alacritty");
        let _session = ApiKeySession::new();
        let _no_write = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        let played = answer_api_key(KeyBatch::each(vec![key(KeyCode::Up), key(KeyCode::Enter)]));
        let shown = last_settled(&played);
        assert!(shown.contains("Security notes:"), "{shown}");
        assert!(
            !played
                .frames
                .iter()
                .any(|frame| frame.to_string().contains("Select login method:")),
            "the skipped OAuth step drew its login"
        );
        assert_eq!(
            onboarding_events(),
            vec![
                (
                    "tengu_began_setup".to_string(),
                    json!({ "oauthEnabled": true })
                ),
                step_event(true, "theme"),
                step_event(true, "api-key"),
                step_event(true, "oauth"),
                step_event(true, "security"),
            ]
        );
    }

    #[test]
    fn onboarding_keeps_the_api_key_step_it_mounted_with_after_the_answer_is_saved() {
        // CC :128-141 works out the key needing approval once. Rejecting it
        // records the answer (writes on, in a scratch config home) and the
        // steps keep the api-key step, so the next is OAuth; worked out
        // again, the step would be gone and the next index security.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(true, "alacritty");
        let _session = ApiKeySession::new();
        let root =
            std::env::temp_dir().join(format!("onboarding-api-key-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        clear_global_config_cache_for_testing();
        let shown = last_settled(&answer_api_key(KeyBatch::each(vec![key(KeyCode::Enter)])));
        let rejected = load_global_config()
            .custom_api_key_responses
            .and_then(|responses| responses.rejected);
        clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(rejected, Some(vec![API_KEY_TRUNCATED.to_string()]));
        assert!(shown.contains("Select login method:"), "{shown}");
    }

    #[test]
    fn onboarding_api_key_step_follows_the_raw_key_and_its_recorded_answer() {
        // CC :128-141: a truthy ANTHROPIC_API_KEY, unless on homespace, needs
        // approval when the config has no answer for its last 20 characters,
        // taken untrimmed (normalizeApiKeyForConfig). OAuth off: theme,
        // [api-key], security; Enter passes the theme.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "WezTerm");
        let shows_api_key_step = |api_key: &str, approved: Vec<String>| {
            let _key = EnvVarGuard::set("ANTHROPIC_API_KEY", api_key);
            let previous = replace_test_global_config(Some(GlobalConfig {
                custom_api_key_responses: Some(CustomApiKeyResponses {
                    approved: Some(approved),
                    rejected: None,
                }),
                ..GlobalConfig::default()
            }));
            let (played, _) = play_onboarding(false, false, enters(1));
            replace_test_global_config(previous);
            let text = last_settled(&played);
            let shown = text.contains("Do you want to use this API key?");
            assert_ne!(shown, text.contains("Security notes:"), "{text}");
            shown
        };
        assert!(!shows_api_key_step("", Vec::new()));
        let raw = format!("{API_KEY}\r");
        // The carriage return stays in the key looked up.
        assert!(shows_api_key_step(
            &raw,
            vec![API_KEY_TRUNCATED.to_string()]
        ));
        assert!(!shows_api_key_step(
            &raw,
            vec!["bcdefghijklmnopqrst\r".to_string()]
        ));
        // `USER_TYPE === 'ant'` is the internal build.
        let _homespace = EnvVarGuard::set("COO_RUNNING_ON_HOMESPACE", "1");
        assert_eq!(
            shows_api_key_step(&raw, Vec::new()),
            !build_audience().is_internal()
        );
    }

    #[test]
    fn onboarding_terminal_setup_confirm_no_sees_escape_before_the_select() {
        // CC Onboarding.tsx:258-265 registers confirm:no when Onboarding
        // mounts, ahead of the terminal-setup Select, which registers no
        // active context. With Esc unbound in Confirmation, that unbound
        // match stops Esc (useKeybinding.ts:182-186) before the Select's
        // cancel; n still skips. Theme, security, then terminal setup.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "alacritty");
        let to_terminal_setup = |last: KeyCode| {
            KeyBatch::each(vec![key(KeyCode::Enter), key(KeyCode::Enter), key(last)])
        };
        let (escaped, dones) = play_onboarding(true, false, to_terminal_setup(KeyCode::Esc));
        assert_eq!(dones, 0);
        let shown = last_settled(&escaped);
        assert!(
            shown.contains("Use Claude Code's terminal setup?"),
            "{shown}"
        );
        let (_, dones) = play_onboarding(true, false, to_terminal_setup(KeyCode::Char('n')));
        assert_eq!(dones, 1);
    }

    #[test]
    fn onboarding_keys_in_one_read_advance_from_the_step_they_were_rendered_at() {
        // CC :57-70: `handleSecurityContinue` closes over the render's
        // `currentStepIndex`, so two Enters read together both go to the
        // step after security; the second does not also leave terminal
        // setup.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "alacritty");
        let mut batches = enters(1);
        batches.push(KeyBatch::new(vec![
            key(KeyCode::Enter),
            key(KeyCode::Enter),
        ]));
        let (played, dones) = play_onboarding(false, false, batches);
        assert_eq!(dones, 0);
        let shown = last_settled(&played);
        assert!(
            shown.contains("Use Claude Code's terminal setup?"),
            "{shown}"
        );
    }

    #[test]
    fn onboarding_theme_step_uses_official_theme_picker_intro() {
        // Without OAuth the theme step comes first.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "WezTerm");
        let text = render_onboarding_text();

        assert!(text.contains("Let's get started."), "canvas=\n{text}");
        assert!(
            text.contains("Choose the text style that looks best with your terminal"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("To change this later, run /theme"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("Esc to cancel"), "canvas=\n{text}");
    }

    #[test]
    fn onboarding_oauth_step_delegates_to_console_oauth_flow_idle_state() {
        // OAuth on: preflight (Enter passes it, the port's offset), theme,
        // then the OAuth step.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(true, "WezTerm");
        let (played, _) = play_onboarding(false, false, enters(2));
        let text = last_settled(&played);

        assert!(
            text.contains("Claude Code can be used with your Claude subscription"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Select login method:"), "canvas=\n{text}");
        assert!(
            text.contains("Claude account with subscription"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn onboarding_oauth_step_moves_on_with_the_keys_its_login_select_leaves() {
        // The offset at the key handler: Tab and Esc on the OAuth step move
        // on through `goToNextStep`, logged. Enter is the login Select's, as
        // in CC, and is not pressed here: it would start a login. OAuth on:
        // preflight, theme, oauth, security.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(true, "WezTerm");
        for code in [KeyCode::Tab, KeyCode::Esc] {
            let mut batches = enters(2);
            batches.push(KeyBatch::after("Select login method:", vec![key(code)]));
            let (played, _) = play_onboarding(false, false, batches);
            let shown = last_settled(&played);
            assert!(shown.contains("Security notes:"), "{code:?}: {shown}");
        }
        let run = [
            (
                "tengu_began_setup".to_string(),
                json!({ "oauthEnabled": true }),
            ),
            step_event(true, "theme"),
            step_event(true, "oauth"),
            step_event(true, "security"),
        ];
        assert_eq!(onboarding_events(), [run.clone(), run].concat());
    }

    #[test]
    fn onboarding_terminal_setup_step_renders_official_copy_and_options() {
        // CC :181-192: Apple Terminal is offered setup on macOS, with its own
        // recommendation; elsewhere an editor terminal is.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let (program, recommendation) = if cfg!(target_os = "macos") {
            (
                "Apple_Terminal",
                "Option+Enter for newlines and visual bell",
            )
        } else {
            ("alacritty", "Shift+Enter for newlines")
        };
        let _env = onboarding_env(false, program);
        let (played, _) = play_onboarding(false, false, enters(2));
        let text = last_settled(&played);

        assert!(
            text.contains("Use Claude Code's terminal setup?"),
            "canvas=\n{text}"
        );
        assert!(text.contains(recommendation), "canvas=\n{text}");
        assert!(
            text.contains("Yes, use recommended settings"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("No, maybe later with /terminal-setup"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Enter to confirm · Esc to skip"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn onboarding_security_enter_invokes_done_without_external_side_effects() {
        // CC :236-246: Enter on the last step, security when terminal setup
        // is not offered, is `onDone()`, once.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "WezTerm");
        let (_, dones) = play_onboarding(false, false, enters(2));
        assert_eq!(dones, 1);
    }

    /// CC :51-55 and :57-70: the setup start and each step reached are
    /// logged with whether OAuth is on.
    #[test]
    fn onboarding_logs_the_setup_start_and_each_step_reached() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = onboarding_env(false, "alacritty");
        play_onboarding(false, false, enters(2));
        assert_eq!(
            onboarding_events(),
            vec![
                (
                    "tengu_began_setup".to_string(),
                    json!({ "oauthEnabled": false })
                ),
                step_event(false, "security"),
                step_event(false, "terminal-setup"),
            ]
        );
    }

    // CC Onboarding.tsx:208-218: select install awaits settlement; refusal and
    // cancellation advance without calling the installer. Real keybinding
    // contexts and the production file installer are required in this fixture.
    /// Each key is sent once a frame shows its text, if it names one: an
    /// Enter read with an arrow would take the option focused before the
    /// arrow, as CC's does.
    fn run_terminal_onboarding(
        keys: Vec<(KeyCode, Option<&'static str>)>,
        fail_write: bool,
    ) -> (usize, bool) {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("terminal-onboarding-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        // Theme, security, then terminal setup (offered in Alacritty). The
        // home directory is the scratch one too, so an installer that misses
        // XDG writes there rather than to the host's.
        let _env = onboarding_env(false, "alacritty");
        let _vars = [
            EnvVarGuard::set("HOME", &root),
            EnvVarGuard::set("USERPROFILE", &root),
            EnvVarGuard::set("XDG_CONFIG_HOME", root.join("xdg")),
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
            EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
        ];
        if fail_write {
            std::fs::write(root.join("xdg"), "not a directory").unwrap();
        }
        clear_global_config_cache_for_testing();
        let done = Arc::new(Mutex::new(Vec::new()));
        let output = root.join("xdg/alacritty/alacritty.toml");
        let done_callback = done.clone();
        let callback_path = output.clone();
        // The install settles before the step completes; the completion may
        // draw nothing, so it is also signalled.
        let (completed, completions) = async_channel::unbounded::<()>();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(async move {
            // Under ScriptExit, so the run ends on SCRIPT_EXIT_KEY and the
            // completions are counted to the end of the frames.
            let mut app = element! {
                ScriptExit {
                    ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                        ContextProvider(value: Context::owned(*theme::current())) {
                            ThemeProvider(
                                initial_state: Some(ThemeSetting::Named(ThemeName::Dark)),
                                on_theme_save: Some(Arc::new(|_| {}) as ThemeSaveHandler),
                            ) {
                                // The theme step's picker reads AppState (its
                                // setup dialog's provider, interactiveHelpers.tsx:127).
                                AppStateProvider(
                                    children: ProviderChildren::new(move || {
                                        let done_callback = Arc::clone(&done_callback);
                                        let callback_path = callback_path.clone();
                                        let completed = completed.clone();
                                        element! {
                                            Onboarding(
                                                on_done: move |_| {
                                                    done_callback.lock().unwrap().push(callback_path.exists());
                                                    let _ = completed.try_send(());
                                                },
                                            )
                                        }
                                        .into_any()
                                    }),
                                )
                            }
                        }
                    }
                }
            };
            let (sender, events) = async_channel::unbounded();
            let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events).with_size(120,40)));
            // Enter picks a theme, then Enter leaves the security notes, each
            // once its step is on screen; then the keys under test.
            for (key_code, next_step) in [
                (KeyCode::Enter, "Security notes:"),
                (KeyCode::Enter, "Use Claude Code's terminal setup?"),
            ] {
                sender.send(key(key_code)).await.unwrap();
                eprintln!("terminal onboarding: waiting for {next_step:?}");
                loop {
                    let frame = frames.next().await.expect("the onboarding ended").to_string();
                    if frame.contains(next_step) {
                        break;
                    }
                }
            }
            for (code, after) in keys {
                if let Some(after) = after {
                    eprintln!("terminal onboarding: waiting for {after:?}");
                    loop {
                        let frame = frames.next().await.expect("the onboarding ended").to_string();
                        if frame.contains(after) {
                            break;
                        }
                    }
                }
                sender.send(key(code)).await.unwrap();
            }
            // Frames keep the step running until it completes; one that never
            // completes leaves the test to the harness timeout.
            eprintln!("terminal onboarding: waiting for onDone");
            while done.lock().unwrap().is_empty() {
                race(
                    async {
                        frames.next().await.expect("the onboarding ended");
                    },
                    async {
                        let _ = completions.recv().await;
                    },
                )
                .await;
            }
            // Then to the end of the frames, so a second call made later is
            // counted: one action calls it exactly once.
            eprintln!("terminal onboarding: exiting");
            sender.send(key(SCRIPT_EXIT_KEY)).await.unwrap();
            while frames.next().await.is_some() {}
            let observed = done.lock().unwrap();
            (observed.len(), observed.first().copied().unwrap_or(false))
        });
        clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(root);
        result
    }

    #[test]
    fn onboarding_terminal_install_matches_official_completion_after_write() {
        assert_eq!(
            run_terminal_onboarding(vec![(KeyCode::Enter, None)], false),
            (1, true)
        );
    }

    #[test]
    fn onboarding_terminal_install_matches_official_rejection_still_advances() {
        assert_eq!(
            run_terminal_onboarding(vec![(KeyCode::Enter, None)], true),
            (1, false)
        );
    }

    #[test]
    fn onboarding_terminal_skip_matches_official_no_installer() {
        assert_eq!(
            run_terminal_onboarding(
                vec![(KeyCode::Down, None), (KeyCode::Enter, Some("❯ 2."))],
                false
            ),
            (1, false)
        );
    }

    #[test]
    fn onboarding_terminal_escape_matches_official_single_cancel() {
        assert_eq!(
            run_terminal_onboarding(vec![(KeyCode::Esc, None)], false),
            (1, false)
        );
    }
}
