//! Maps to: CC `components/permissions/SandboxPermissionRequest.tsx`.
//!
//! Ports the sandbox network-host permission dialog boundary. Runtime sandbox
//! enforcement and settings persistence stay in `utils/sandbox/*`; this
//! component only renders the official copy/options and emits the user response
//! shape consumed by the sandbox adapter.

use super::permission_dialog::PermissionDialog;
use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::utils::sandbox::sandbox_adapter::{
    NetworkHostPattern, should_allow_managed_sandbox_domains_only,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxPermissionResponse {
    pub allow: bool,
    pub persist_to_settings: bool,
}

#[derive(Default, Props)]
pub struct SandboxPermissionRequestProps<'a> {
    pub host_pattern: Option<NetworkHostPattern>,
    pub on_user_response: HandlerMut<'a, SandboxPermissionResponse>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxPermissionOptionValue {
    Yes,
    YesDontAskAgain,
    No,
}

impl SandboxPermissionOptionValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::YesDontAskAgain => "yes-dont-ask-again",
            Self::No => "no",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SandboxPermissionOption {
    pub label: String,
    /// The label's styled spans where CC's is a `<Text>` with a bold part.
    pub label_segments: Option<SelectOptionLabel>,
    pub value: SandboxPermissionOptionValue,
}

impl SandboxPermissionOption {
    fn select(label: impl Into<String>, value: SandboxPermissionOptionValue) -> Self {
        Self {
            label: label.into(),
            label_segments: None,
            value,
        }
    }

    fn with_bold_tail(mut self, plain: &str, bold: &str) -> Self {
        let mut bold_segment = StyledSegment::new(bold);
        bold_segment.styles.bold = Some(true);
        self.label_segments = Some(vec![StyledSegment::new(plain), bold_segment]);
        self
    }

    pub fn to_select_option(&self) -> SelectOptionData {
        SelectOptionData {
            label: self.label.clone(),
            description: None,
            dim_description: true,
            value: self.value.as_str().to_string(),
            disabled: false,
            input: None,
        }
    }
}

/// Maps to: CC `SandboxPermissionRequest` `options` array (`:53-75`), the
/// host and "(esc)" bold.
pub fn sandbox_permission_options(
    host: &str,
    managed_domains_only: bool,
) -> Vec<SandboxPermissionOption> {
    let mut options = vec![SandboxPermissionOption::select(
        "Yes",
        SandboxPermissionOptionValue::Yes,
    )];
    if !managed_domains_only {
        options.push(
            SandboxPermissionOption::select(
                format!("Yes, and don't ask again for {host}"),
                SandboxPermissionOptionValue::YesDontAskAgain,
            )
            .with_bold_tail("Yes, and don't ask again for ", host),
        );
    }
    options.push(
        SandboxPermissionOption::select(
            "No, and tell Claude what to do differently (esc)",
            SandboxPermissionOptionValue::No,
        )
        .with_bold_tail("No, and tell Claude what to do differently ", "(esc)"),
    );
    options
}

/// Maps to: CC `onSelect` switch response shape.
pub fn sandbox_permission_response_for_option(
    value: SandboxPermissionOptionValue,
) -> SandboxPermissionResponse {
    match value {
        SandboxPermissionOptionValue::Yes => SandboxPermissionResponse {
            allow: true,
            persist_to_settings: false,
        },
        SandboxPermissionOptionValue::YesDontAskAgain => SandboxPermissionResponse {
            allow: true,
            persist_to_settings: true,
        },
        SandboxPermissionOptionValue::No => SandboxPermissionResponse {
            allow: false,
            persist_to_settings: false,
        },
    }
}

/// Maps to: CC `SandboxPermissionRequest`.
#[component]
pub fn SandboxPermissionRequest<'a>(
    props: &mut SandboxPermissionRequestProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let host = props
        .host_pattern
        .as_ref()
        .map(|pattern| pattern.host.clone())
        .unwrap_or_default();
    // CC `:51`.
    let options = sandbox_permission_options(&host, should_allow_managed_sandbox_domains_only());
    let select_options = options
        .iter()
        .map(SandboxPermissionOption::to_select_option)
        .collect::<Vec<_>>();
    let option_labels = options
        .iter()
        .filter_map(|option| {
            option
                .label_segments
                .clone()
                .map(|segments| (option.value.as_str().to_string(), segments))
        })
        .collect::<BTreeMap<_, _>>();

    // CC `:88-101` `<Select options onChange={onSelect} onCancel>`: numbered,
    // the default viewport; the cancel answers `{allow: false,
    // persistToSettings: false}`, as "no" does.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: select_options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled();
    let chosen = accepted
        .and_then(|value| {
            options
                .iter()
                .find(|option| option.value.as_str() == value)
                .map(|option| option.value)
        })
        .or(cancelled.then_some(SandboxPermissionOptionValue::No));
    if let Some(value) = chosen {
        (props.on_user_response)(sandbox_permission_response_for_option(value));
    }
    let navigation = state.navigation.snapshot();

    element! {
        PermissionDialog(title: "Network request outside of sandbox".to_string()) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Host:".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    Text(content: format!(" {host}"), wrap: TextWrap::Wrap)
                }
                View(margin_top: 1u32) {
                    Text(content: "Do you want to allow this connection?".to_string(), wrap: TextWrap::Wrap)
                }
                View {
                    Select(
                        options: select_options,
                        option_labels,
                        focused_index: navigation.focused_index().unwrap_or(0),
                        visible_from_index: navigation.visible_from_index,
                        visible_option_count: navigation.visible_option_count,
                        selected_value: state.committed_value(),
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn render_sandbox(host: &str) -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                SandboxPermissionRequest(host_pattern: Some(NetworkHostPattern::new(host)))
            }
        }
        .render(Some(120))
        .to_string()
    }

    /// Shows what `on_user_response` received and the store's overlays, so a
    /// test can wait for the frame that carries them.
    #[component]
    fn SandboxSelectHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let mut calls = hooks.use_state(Vec::<SandboxPermissionResponse>::new);
        let overlays = {
            let mut overlays = store
                .get()
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>();
            overlays.sort();
            overlays.join(",")
        };
        let shown = format!(
            "overlays=[{overlays}] calls=[{}]",
            calls
                .read()
                .iter()
                .map(|response| format!(
                    "allow:{} persist:{}",
                    response.allow, response.persist_to_settings
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            SandboxPermissionRequest(
                                host_pattern: Some(NetworkHostPattern::new("api.example.com")),
                                on_user_response: move |value| calls.write().push(value),
                            )
                            Text(content: shown)
                        }
                    }
                }
            }
        }
    }

    /// The harness's last frame once `batches` have been played, each key
    /// waiting for the visible change its predecessor led to.
    fn answer_sandbox(batches: Vec<KeyBatch>) -> String {
        let played = play_keys(
            element!(SandboxSelectHarness).into_any(),
            (120, 30),
            batches,
        );
        played.frames.last().expect("a frame").to_string()
    }

    /// The overlay is up: the dialog is ready for keys.
    fn ready(keys: Vec<TerminalEvent>) -> KeyBatch {
        KeyBatch::after("overlays=[select]", keys)
    }

    #[test]
    fn sandbox_permission_options_match_official_managed_domain_gate() {
        let options = sandbox_permission_options("api.example.com", false);
        assert_eq!(options[0].label, "Yes");
        assert_eq!(
            options[1].label,
            "Yes, and don't ask again for api.example.com"
        );
        assert_eq!(
            options[2].label,
            "No, and tell Claude what to do differently (esc)"
        );
        // CC `:58-62`, `:68-72`: the host and "(esc)" are bold spans; the
        // spans spell out the plain label.
        let spans = |option: &SandboxPermissionOption| {
            option
                .label_segments
                .iter()
                .flatten()
                .map(|segment| (segment.text.clone(), segment.styles.bold == Some(true)))
                .collect::<Vec<_>>()
        };
        assert_eq!(spans(&options[0]), Vec::new());
        assert_eq!(
            spans(&options[1]),
            vec![
                ("Yes, and don't ask again for ".to_string(), false),
                ("api.example.com".to_string(), true),
            ]
        );
        assert_eq!(
            spans(&options[2]),
            vec![
                (
                    "No, and tell Claude what to do differently ".to_string(),
                    false
                ),
                ("(esc)".to_string(), true),
            ]
        );
        for option in &options[1..] {
            let joined = spans(option)
                .into_iter()
                .map(|(text, _)| text)
                .collect::<String>();
            assert_eq!(joined, option.label);
        }

        let managed = sandbox_permission_options("api.example.com", true);
        assert_eq!(managed.len(), 2);
        assert!(
            !managed
                .iter()
                .any(|option| option.value == SandboxPermissionOptionValue::YesDontAskAgain)
        );
    }

    #[test]
    fn sandbox_permission_response_shape_matches_official_switch() {
        assert_eq!(
            sandbox_permission_response_for_option(SandboxPermissionOptionValue::Yes),
            SandboxPermissionResponse {
                allow: true,
                persist_to_settings: false,
            }
        );
        assert_eq!(
            sandbox_permission_response_for_option(SandboxPermissionOptionValue::YesDontAskAgain),
            SandboxPermissionResponse {
                allow: true,
                persist_to_settings: true,
            }
        );
        assert_eq!(
            sandbox_permission_response_for_option(SandboxPermissionOptionValue::No),
            SandboxPermissionResponse {
                allow: false,
                persist_to_settings: false,
            }
        );
    }

    #[test]
    fn sandbox_permission_request_renders_official_copy_and_options() {
        let text = render_sandbox("api.example.com");
        assert!(
            text.contains("Network request outside of sandbox"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Host:"), "canvas=\n{text}");
        assert!(text.contains("api.example.com"), "canvas=\n{text}");
        assert!(
            text.contains("Do you want to allow this connection?"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Yes"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don't ask again for api.example.com"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("No, and tell Claude what to do differently"),
            "canvas=\n{text}"
        );
    }

    /// CC `:51`, `:55-66`: with the policy's
    /// `sandbox.network.allowManagedDomainsOnly` there is no "don't ask
    /// again" option.
    #[test]
    fn sandbox_permission_request_hides_persistent_option_when_managed_only() {
        let (home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let managed = home.config_dir().join("managed");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"sandbox": {"network": {"allowManagedDomainsOnly": true}}}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();

        let text = render_sandbox("api.example.com");
        assert!(text.contains("1. Yes"), "canvas=\n{text}");
        assert!(
            !text.contains("don't ask again"),
            "managed-only policy should suppress persistent option; canvas=\n{text}"
        );
        assert!(
            text.contains("2. No, and tell Claude what to do differently"),
            "canvas=\n{text}"
        );
    }

    /// CC `:88-101`: the shared Select — numbered, under its `select` overlay
    /// — answering through `onSelect`, and Esc through `onCancel` with
    /// `{allow: false, persistToSettings: false}`.
    #[test]
    fn sandbox_permission_request_answers_through_the_shared_select() {
        let first = answer_sandbox(vec![ready(Vec::new())]);
        for line in [
            "❯ 1. Yes",
            "2. Yes, and don't ask again for api.example.com",
            "3. No, and tell Claude what to do differently (esc)",
        ] {
            assert!(first.contains(line), "{line}\nframe=\n{first}");
        }
        assert!(
            first.contains("overlays=[select] calls=[]"),
            "frame=\n{first}"
        );
        let digit = answer_sandbox(vec![ready(vec![key(KeyCode::Char('2'))])]);
        assert!(
            digit.contains("calls=[allow:true persist:true]"),
            "frame=\n{digit}"
        );
        let arrows = answer_sandbox(vec![
            ready(vec![key(KeyCode::Up)]),
            KeyBatch::after("❯ 3.", vec![key(KeyCode::Enter)]),
        ]);
        assert!(
            arrows.contains("calls=[allow:false persist:false]"),
            "Up from the first option wraps to the last; frame=\n{arrows}"
        );
        let esc = answer_sandbox(vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(
            esc.contains("calls=[allow:false persist:false]"),
            "frame=\n{esc}"
        );
    }
}
