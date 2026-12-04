//! Maps to: CC
//! `components/permissions/WebFetchPermissionRequest/WebFetchPermissionRequest.tsx`.
//!
//! Ports the WebFetch-specific permission dialog boundary: URL/prompt preview,
//! domain-scoped allow option construction, and cancel/selection handling. The
//! network execution path remains owned by `tools/web_fetch_tool`.

use super::permission_dialog::PermissionDialog;
use super::permission_rule_explanation::{PermissionRuleExplanation, PermissionRuleToolType};
use super::worker_badge::WorkerBadgeProps;
use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::types::permissions::{
    PermissionBehavior, PermissionPromptChoice, PermissionPromptResponse,
    PermissionRequest as PermissionRequestData, PermissionUpdate, PermissionUpdateDestination,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFetchPermissionOptionValue {
    Yes,
    YesDontAskAgainDomain,
    No,
}

impl WebFetchPermissionOptionValue {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::YesDontAskAgainDomain => "yes-dont-ask-again-domain",
            Self::No => "no",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebFetchPermissionOption {
    pub label: String,
    /// The label's styled spans where CC's is a `<Text>` with a bold part.
    pub label_segments: Option<SelectOptionLabel>,
    pub value: WebFetchPermissionOptionValue,
}

impl WebFetchPermissionOption {
    fn select(label: impl Into<String>, value: WebFetchPermissionOptionValue) -> Self {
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

#[derive(Default, Props)]
pub struct WebFetchPermissionRequestProps {
    pub request: Option<PermissionRequestData>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// Maps to: CC `PermissionRequestProps.verbose`
    /// (`WebFetchPermissionRequest.tsx:33`), consumed at `:120-129` as
    /// `WebFetchTool.renderToolUseMessage(input, { theme, verbose })`.
    /// `UI.tsx:17-20` returns the bare url unless verbose, in which case it
    /// returns `url: "…", prompt: "…"`.
    pub verbose: bool,
    /// The row's answer, CC `onChange`'s `toolUseConfirm.onAllow(...)` or
    /// `toolUseConfirm.onReject()` (`:83-117`).
    pub on_select: Handler<PermissionPromptResponse>,
    /// CC `onReject`, the REPL's `handleQueuedCommandOnCancel`.
    pub on_reject: Handler<()>,
}

fn default_request() -> PermissionRequestData {
    PermissionRequestData {
        permission_result: None,
        id: String::new(),
        tool_use_id: String::new(),
        tool_name: "WebFetch".to_string(),
        mcp_info: None,
        decision_reason: None,
        description: String::new(),
        message: String::new(),
        input_summary: String::new(),
        input: serde_json::Value::Null,
        call_input: None,
        rule: crate::types::permissions::PermissionRuleValue::new("WebFetch", None),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_compound_command: false,
        mode: crate::types::permissions::PermissionMode::Default,
    }
}

/// Maps to: CC `inputToPermissionRuleContent(...)` in
/// `WebFetchPermissionRequest.tsx:15-27`, the component's own copy of
/// `webFetchToolInputToPermissionRuleContent`: `WebFetchTool.inputSchema`
/// `safeParse`, then `new URL(url).hostname`; a failed parse or a throw is
/// `` `input:${input.toString()}` ``.
pub fn web_fetch_input_to_permission_rule_content(input: &serde_json::Value) -> String {
    crate::utils::zod::safe_parse(crate::tools::web_fetch_tool::input_schema(), input)
        .ok()
        .and_then(|parsed| {
            let url = ada_url::Url::parse(parsed.get("url")?.as_str()?, None).ok()?;
            Some(format!("domain:{}", url.hostname()))
        })
        .unwrap_or_else(|| format!("input:{}", crate::utils::zod::js_string(input)))
}

/// Maps to: CC `WebFetchPermissionRequest.tsx:38`
/// `const { url } = toolUseConfirm.input as { url: string }` — "url is already
/// validated by the input schema" (`:37`), so CC reads the field and nothing
/// else.
///
/// The removed `request.input_summary` fallback was actively wrong here: for
/// WebFetch that field is `domain:{hostname}` / `input:{…}`
/// (`web_fetch_tool::web_fetch_tool_input_to_permission_rule_content`, CC
/// `webFetchToolInputToPermissionRuleContent`), i.e. a rule string, never a URL.
pub fn web_fetch_url_from_request(request: &PermissionRequestData) -> Option<String> {
    request
        .input
        .get("url")
        .and_then(serde_json::Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .map(str::to_string)
}

/// Maps to: CC `new URL(url).hostname` (`WebFetchPermissionRequest.tsx:41`);
/// `None` where it would throw.
pub fn web_fetch_hostname_from_url(url: &str) -> Option<String> {
    ada_url::Url::parse(url, None)
        .ok()
        .map(|url| url.hostname().to_string())
}

/// Maps to: CC `WebFetchTool.renderToolUseMessage(...)` for permission preview.
pub fn web_fetch_permission_preview(request: &PermissionRequestData, verbose: bool) -> String {
    let Some(url) = web_fetch_url_from_request(request) else {
        return String::new();
    };
    let prompt = request
        .input
        .get("prompt")
        .and_then(serde_json::Value::as_str);
    crate::tools::web_fetch_tool::ui::render_tool_use_message(Some(&url), prompt, verbose)
        .unwrap_or_default()
}

/// Maps to: CC WebFetch domain-specific `options` construction (`:50-81`),
/// the hostname and "(esc)" bold.
pub fn web_fetch_permission_options(
    hostname: &str,
    show_always_allow_options: bool,
) -> Vec<WebFetchPermissionOption> {
    let mut options = vec![WebFetchPermissionOption::select(
        "Yes",
        WebFetchPermissionOptionValue::Yes,
    )];
    if show_always_allow_options {
        options.push(
            WebFetchPermissionOption::select(
                format!("Yes, and don't ask again for {hostname}"),
                WebFetchPermissionOptionValue::YesDontAskAgainDomain,
            )
            .with_bold_tail("Yes, and don't ask again for ", hostname),
        );
    }
    options.push(
        WebFetchPermissionOption::select(
            "No, and tell Claude what to do differently (esc)",
            WebFetchPermissionOptionValue::No,
        )
        .with_bold_tail("No, and tell Claude what to do differently ", "(esc)"),
    );
    options
}

/// Maps to: CC `onChange(...)` branches.
pub fn web_fetch_permission_option_to_prompt_choice(
    value: WebFetchPermissionOptionValue,
) -> PermissionPromptChoice {
    match value {
        WebFetchPermissionOptionValue::Yes => PermissionPromptChoice::AllowOnce,
        WebFetchPermissionOptionValue::YesDontAskAgainDomain => PermissionPromptChoice::AlwaysAllow,
        WebFetchPermissionOptionValue::No => PermissionPromptChoice::Deny,
    }
}

/// Maps to CC `WebFetchPermissionRequest.tsx#onChange` (`:83-117`): yes is
/// `onAllow(input, [])`, the domain option `onAllow(input, [addRules
/// localSettings])`, no `onReject()`.
pub fn web_fetch_permission_option_to_prompt_response(
    value: WebFetchPermissionOptionValue,
    request: &PermissionRequestData,
) -> PermissionPromptResponse {
    let choice = web_fetch_permission_option_to_prompt_choice(value);
    let mut response = PermissionPromptResponse::new(choice);
    if value == WebFetchPermissionOptionValue::Yes {
        response = response.with_permission_updates(Vec::new());
    }
    if value == WebFetchPermissionOptionValue::YesDontAskAgainDomain {
        response = response.with_permission_updates(vec![PermissionUpdate::AddRules {
            destination: PermissionUpdateDestination::LocalSettings,
            behavior: PermissionBehavior::Allow,
            rules: vec![crate::types::permissions::PermissionRuleValue::new(
                request.tool_name.clone(),
                Some(web_fetch_input_to_permission_rule_content(&request.input)),
            )],
        }]);
    }
    response
}

/// Maps to: CC `WebFetchPermissionRequest` render path.
#[component]
pub fn WebFetchPermissionRequest(
    props: &mut WebFetchPermissionRequestProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = props.request.clone().unwrap_or_else(default_request);
    // CC `:48`.
    super::hooks::use_permission_request_logging(&mut hooks, &request.tool_use_id);
    // Re-derived 2026-08-26 (#134): CC `WebFetchPermissionRequest.tsx:120-129`
    // passes the component's `verbose` PROP, not a literal `true`. The port
    // hardcoded `true` only because no producer existed above this component.
    let preview = web_fetch_permission_preview(&request, props.verbose);
    let url = web_fetch_url_from_request(&request).unwrap_or_default();
    let hostname = web_fetch_hostname_from_url(&url).unwrap_or_else(|| url.clone());
    // CC `:51`.
    let options = web_fetch_permission_options(
        &hostname,
        crate::utils::permissions::permissions_loader::should_show_always_allow_options(),
    );
    let select_options = options
        .iter()
        .map(WebFetchPermissionOption::to_select_option)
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

    // CC `:140-144` `<Select options onChange onCancel={() => onChange('no')}>`:
    // the default five-row viewport, numbered.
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
        .or(cancelled.then_some(WebFetchPermissionOptionValue::No));
    if let Some(value) = chosen {
        // CC `:110-115`: `toolUseConfirm.onReject(); onReject()`. The
        // answer here wakes the turn's thread at once, where CC's promise
        // lets the turn go on only after both calls, so `on_reject` goes
        // first: the queue is popped before the turn can read it.
        if value == WebFetchPermissionOptionValue::No {
            (props.on_reject)(());
        }
        (props.on_select)(web_fetch_permission_option_to_prompt_response(
            value, &request,
        ));
    }
    let navigation = state.navigation.snapshot();

    element! {
        PermissionDialog(
            title: "Fetch".to_string(),
            worker_badge: props.worker_badge.clone(),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                #(if preview.is_empty() {
                    None
                } else {
                    Some(element! { Text(content: preview.clone(), wrap: TextWrap::Wrap) })
                })
                #(if request.description.trim().is_empty() {
                    None
                } else {
                    Some(element! { Text(content: request.description.clone(), color: theme.inactive, wrap: TextWrap::Wrap) })
                })
            }
            View(flex_direction: FlexDirection::Column) {
                // Maps to: CC `WebFetchPermissionRequest.tsx:135-138` — mounted
                // inside the same `flexDirection="column"` Box, immediately
                // before the "Do you want to allow Claude to fetch this
                // content?" line.
                PermissionRuleExplanation(
                    decision_reason: request.decision_reason.clone(),
                    tool_type: PermissionRuleToolType::Tool,
                    permission_mode: request.mode,
                )
                Text(content: "Do you want to allow Claude to fetch this content?".to_string(), wrap: TextWrap::Wrap)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{PermissionMode, PermissionRuleValue};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn web_fetch_request() -> PermissionRequestData {
        PermissionRequestData {
            permission_result: None,
            id: "req".to_string(),
            tool_use_id: "toolu".to_string(),
            tool_name: "WebFetch".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "Fetch https://Example.com/docs".to_string(),
            message: String::new(),
            input_summary: "https://Example.com/docs".to_string(),
            input: serde_json::json!({
                "url": "https://Example.com/docs",
                "prompt": "summarize"
            }),
            call_input: None,
            rule: PermissionRuleValue::new("WebFetch", Some("domain:example.com".to_string())),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: PermissionMode::Default,
        }
    }

    fn render_web_fetch(props: WebFetchPermissionRequestProps) -> String {
        element! {
            // The dialog writes AppState (`usePermissionRequestLogging`).
            ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
            ContextProvider(value: Context::owned(*theme::current())) {
                WebFetchPermissionRequest(
                    request: props.request,
                    worker_badge: props.worker_badge,
                )
            }
            }
        }
        .render(Some(120))
        .to_string()
    }

    /// An answer as `<choice>`, or with explicit updates
    /// `<choice>[<destination>:<rule content>;…]` (`[]` for CC's `onAllow(input, [])`).
    fn describe_response(response: &PermissionPromptResponse) -> String {
        if !response.permission_updates_explicit {
            return format!("{:?}", response.choice);
        }
        let rules = response
            .permission_updates
            .iter()
            .flat_map(|update| match update {
                PermissionUpdate::AddRules {
                    destination, rules, ..
                } => rules
                    .iter()
                    .map(|rule| {
                        format!(
                            "{destination:?}:{}",
                            rule.rule_content.clone().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>(),
                other => vec![format!("{other:?}")],
            })
            .collect::<Vec<_>>();
        format!("{:?}[{}]", response.choice, rules.join(";"))
    }

    /// Shows what `on_select` received and the store's overlays, so a test
    /// can wait for the frame that carries them.
    #[component]
    fn WebFetchSelectHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        let runtime = hooks.use_const(
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings,
        );
        let calls = hooks.use_state(Vec::<String>::new);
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
        let shown = format!("overlays=[{overlays}] calls=[{}]", calls.read().join(","));
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            WebFetchPermissionRequest(
                                request: Some(web_fetch_request()),
                                on_select: move |response: PermissionPromptResponse| {
                                    let mut calls = calls;
                                    calls.write().push(describe_response(&response));
                                },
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
    fn answer_web_fetch(batches: Vec<KeyBatch>) -> String {
        let played = play_keys(
            element!(WebFetchSelectHarness).into_any(),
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
    fn web_fetch_permission_helpers_match_official_domain_rule_and_options() {
        let request = web_fetch_request();
        assert_eq!(
            web_fetch_input_to_permission_rule_content(&request.input),
            "domain:example.com"
        );
        assert_eq!(
            web_fetch_input_to_permission_rule_content(
                &serde_json::json!({ "url": "mailto:dev@example.com" })
            ),
            "input:[object Object]"
        );
        assert_eq!(
            web_fetch_hostname_from_url("https://User:pass@Example.COM:443/path").as_deref(),
            Some("example.com")
        );
        // WHATWG reads `\` as a path separator in a special URL: the host is
        // evil.com, not the preapproved docs.python.org after the `@`.
        let backslash = serde_json::json!({
            "url": "https://evil.com\\@docs.python.org/",
            "prompt": "p"
        });
        assert_eq!(
            web_fetch_input_to_permission_rule_content(&backslash),
            "domain:evil.com"
        );
        assert_eq!(
            web_fetch_hostname_from_url("https://evil.com\\@docs.python.org/").as_deref(),
            Some("evil.com")
        );
        // `WebFetchTool/UI.tsx:14-20`: bare url when not verbose, the
        // `url: "…", prompt: "…"` form when verbose.
        assert_eq!(
            web_fetch_permission_preview(&request, false),
            "https://Example.com/docs"
        );
        assert_eq!(
            web_fetch_permission_preview(&request, true),
            "url: \"https://Example.com/docs\", prompt: \"summarize\""
        );

        let options = web_fetch_permission_options("example.com", true);
        assert_eq!(
            options
                .iter()
                .map(|option| option.value)
                .collect::<Vec<_>>(),
            vec![
                WebFetchPermissionOptionValue::Yes,
                WebFetchPermissionOptionValue::YesDontAskAgainDomain,
                WebFetchPermissionOptionValue::No,
            ]
        );
        assert_eq!(options[1].label, "Yes, and don't ask again for example.com");
        assert_eq!(
            options[2].label,
            "No, and tell Claude what to do differently (esc)"
        );
        // CC `:62-66`, `:72-76`: the hostname and "(esc)" are bold spans;
        // the spans spell out the plain label.
        let spans = |option: &WebFetchPermissionOption| {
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
                ("example.com".to_string(), true),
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
        assert_eq!(
            web_fetch_permission_option_to_prompt_choice(
                WebFetchPermissionOptionValue::YesDontAskAgainDomain
            ),
            PermissionPromptChoice::AlwaysAllow
        );
    }

    #[test]
    fn web_fetch_permission_request_renders_official_dialog_copy() {
        let text = render_web_fetch(WebFetchPermissionRequestProps {
            request: Some(web_fetch_request()),
            worker_badge: Some(WorkerBadgeProps {
                name: "reader".to_string(),
                color: None,
            }),
            ..WebFetchPermissionRequestProps::default()
        });

        assert!(text.contains("Fetch"), "canvas=\n{text}");
        assert!(text.contains("· @reader"), "canvas=\n{text}");
        // Re-derived 2026-08-26 (#134): `WebFetchPermissionRequest.tsx:120-129`
        // passes the component's `verbose` PROP into
        // `WebFetchTool.renderToolUseMessage`, and `WebFetchTool/UI.tsx:14-20`
        // returns the bare url unless verbose. This fixture leaves `verbose` at
        // its default (false), so the bare url is the official rendering; the
        // `url: "…", prompt: "…"` form asserted before was transcribing the
        // port's hardcoded `verbose: true`.
        assert!(
            !text.contains("url: \"https://Example.com/docs\""),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Fetch https://Example.com/docs"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Do you want to allow Claude to fetch this content?"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Yes"), "canvas=\n{text}");
        assert!(
            text.contains("Yes, and don't ask again for example.com"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("No, and tell Claude what to do differently (esc)"),
            "canvas=\n{text}"
        );
        assert!(
            !text.contains("Do you want to proceed?"),
            "WebFetch uses official domain-specific prompt copy, not generic PermissionPrompt; canvas=\n{text}"
        );
    }

    /// Maps to: CC `WebFetchPermissionRequest.tsx:134-139` —
    /// `<PermissionRuleExplanation permissionResult={toolUseConfirm.permissionResult}
    /// toolType="tool" />` is the first child of the `flexDirection="column"`
    /// Box, immediately before "Do you want to allow Claude to fetch this
    /// content?". `toolType` is `"tool"` at `:137`, and
    /// `PermissionRuleExplanation.tsx:95-97` renders nothing without a reason.
    #[test]
    fn web_fetch_permission_request_matches_official_rule_explanation_mount() {
        let mut request = web_fetch_request();
        request.decision_reason = Some(
            crate::utils::permissions::permission_result::PermissionDecisionReason::Rule {
                rule: crate::types::permissions::PermissionRule {
                    source: crate::types::permissions::PermissionRuleSource::LocalSettings,
                    rule_behavior: PermissionBehavior::Ask,
                    rule_value: PermissionRuleValue::new(
                        "WebFetch",
                        Some("domain:example.com".to_string()),
                    ),
                },
            },
        );

        let with_reason = render_web_fetch(WebFetchPermissionRequestProps {
            request: Some(request),
            ..WebFetchPermissionRequestProps::default()
        });

        assert!(
            with_reason.contains(
                "Permission rule WebFetch(domain:example.com) requires confirmation for this"
            ),
            "canvas=\n{with_reason}"
        );
        assert!(
            with_reason.contains("tool."),
            "toolType is \"tool\" at CC :137; canvas=\n{with_reason}"
        );
        assert!(
            with_reason.contains("/permissions to update rules"),
            "canvas=\n{with_reason}"
        );
        // CC :135-138 sits ABOVE the :139 prompt line.
        let explanation_at = with_reason
            .find("Permission rule WebFetch(domain:example.com)")
            .expect("explanation rendered");
        let prompt_at = with_reason
            .find("Do you want to allow Claude to fetch this content?")
            .expect("prompt rendered");
        assert!(
            explanation_at < prompt_at,
            "explanation must precede the fetch prompt; canvas=\n{with_reason}"
        );

        let without_reason = render_web_fetch(WebFetchPermissionRequestProps {
            request: Some(web_fetch_request()),
            ..WebFetchPermissionRequestProps::default()
        });
        assert!(
            !without_reason.contains("Permission rule"),
            "canvas=\n{without_reason}"
        );
        assert!(
            !without_reason.contains("/permissions to update rules"),
            "canvas=\n{without_reason}"
        );
    }

    /// CC `:140-144`: the shared Select — numbered options under its
    /// `select` overlay (`use-select-input.ts:99-101`, which keeps the REPL's
    /// cancel handler off Esc during a turn), arrows and Enter, a digit, and
    /// Esc answering `no` through `onCancel={() => onChange('no')}`.
    #[test]
    fn web_fetch_permission_request_answers_through_the_shared_select() {
        let first = answer_web_fetch(vec![ready(Vec::new())]);
        for line in [
            "❯ 1. Yes",
            "2. Yes, and don't ask again for example.com",
            "3. No, and tell Claude what to do differently (esc)",
        ] {
            assert!(first.contains(line), "{line}\nframe=\n{first}");
        }
        assert!(
            first.contains("overlays=[select] calls=[]"),
            "frame=\n{first}"
        );

        // CC `:85-87`: `onAllow(input, [])`.
        let enter = answer_web_fetch(vec![ready(vec![key(KeyCode::Enter)])]);
        assert!(enter.contains("calls=[AllowOnce[]]"), "frame=\n{enter}");
        // CC `:89-105`: the domain rule, to local settings.
        let arrows = answer_web_fetch(vec![
            ready(vec![key(KeyCode::Down)]),
            KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
        ]);
        assert!(
            arrows.contains("calls=[AlwaysAllow[LocalSettings:domain:example.com]]"),
            "frame=\n{arrows}"
        );
        let digit = answer_web_fetch(vec![ready(vec![key(KeyCode::Char('3'))])]);
        assert!(digit.contains("calls=[Deny]"), "frame=\n{digit}");
        let esc = answer_web_fetch(vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(esc.contains("calls=[Deny]"), "frame=\n{esc}");
    }

    /// CC `:51` `shouldShowAlwaysAllowOptions()`: with the managed-only
    /// policy (`allowManagedPermissionRulesOnly`) there is no "don't ask
    /// again" option.
    #[test]
    fn web_fetch_permission_request_hides_always_allow_under_the_managed_only_policy() {
        let (home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        let managed = home.config_dir().join("managed");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"allowManagedPermissionRulesOnly": true}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();

        let text = render_web_fetch(WebFetchPermissionRequestProps {
            request: Some(web_fetch_request()),
            ..WebFetchPermissionRequestProps::default()
        });
        assert!(!text.contains("don't ask again"), "canvas=\n{text}");
        assert!(
            text.contains("2. No, and tell Claude what to do differently (esc)"),
            "canvas=\n{text}"
        );
    }
}
