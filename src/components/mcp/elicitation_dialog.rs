//! Maps to: CC `components/mcp/ElicitationDialog.tsx`.
//!
//! Intentional safety divergence: the official URL dialog calls `openBrowser`
//! when the user accepts/reopens a URL. Cometix does not launch external
//! browsers from this component; it emits the same accept/retry/dismiss actions
//! and leaves any future safe browser-opening policy to the MCP service/runtime
//! boundary.

use crate::components::design_system::dialog::Dialog;
use crate::constants::figures;
use crate::services::mcp::elicitation_handler::{
    ElicitationAction, ElicitationRequestEvent, ElicitationRequestParams, ElicitationResult,
    ElicitationWaitingDismissAction,
};
use crate::utils::mcp::elicitation_validation::get_format_hint;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ElicitationButton {
    Accept,
    Decline,
    Open,
    Action,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UrlDialogPhase {
    Prompt,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlParts {
    pub before_domain: String,
    pub domain: String,
    pub after_domain: String,
}

/// Maps to: CC `ElicitationURLDialog` domain highlighting
/// (`ElicitationDialog.tsx:1339-1350`): `domain` is `new URL(url).hostname`,
/// found in `url` with `indexOf` and cut out with `slice`, both on UTF-16 code
/// units. When the hostname is not spelled as in `url` (upper case, IDN),
/// `indexOf` is -1 and `slice` reads it from the end, as in CC. A URL that
/// does not parse is all `domain`.
pub fn split_url_for_display(url: &str) -> UrlParts {
    let Ok(parsed) = ada_url::Url::parse(url, None) else {
        return UrlParts {
            before_domain: String::new(),
            domain: url.to_string(),
            after_domain: String::new(),
        };
    };
    let domain = parsed.hostname().to_string();
    let units: Vec<u16> = url.encode_utf16().collect();
    let domain_length = domain.encode_utf16().count() as isize;
    let domain_start = crate::utils::string_utils::utf16_index_of(
        &units,
        &domain.encode_utf16().collect::<Vec<_>>(),
        0,
    )
    .map_or(-1, |start| start as isize);
    // `String.prototype.slice(start, end)`: a negative bound counts from the end.
    let slice = |start: isize, end: isize| {
        let len = units.len() as isize;
        let clamp = |index: isize| {
            if index < 0 {
                (len + index).max(0)
            } else {
                index.min(len)
            }
        };
        let (start, end) = (clamp(start), clamp(end));
        if start >= end {
            String::new()
        } else {
            String::from_utf16_lossy(&units[start as usize..end as usize])
        }
    };
    UrlParts {
        before_domain: slice(0, domain_start),
        after_domain: slice(domain_start + domain_length, units.len() as isize),
        domain,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct FormFieldView {
    name: String,
    title: String,
    description: Option<String>,
    is_required: bool,
    value: Option<Value>,
    schema: Value,
}

fn schema_required_names(schema: &Value) -> Vec<String> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn form_fields_from_schema(schema: &Value) -> Vec<FormFieldView> {
    let required = schema_required_names(schema);
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .iter()
                .map(|(name, prop_schema)| FormFieldView {
                    name: name.clone(),
                    title: prop_schema
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_string(),
                    description: prop_schema
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    is_required: required.iter().any(|candidate| candidate == name),
                    value: prop_schema.get("default").cloned(),
                    schema: prop_schema.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn default_form_content(fields: &[FormFieldView]) -> Option<Value> {
    let mut content = Map::new();
    for field in fields {
        if let Some(value) = &field.value {
            content.insert(field.name.clone(), value.clone());
        }
    }
    (!content.is_empty()).then(|| Value::Object(content))
}

#[derive(Default, Props)]
pub struct ElicitationDialogProps {
    pub event: Option<ElicitationRequestEvent>,
    pub on_response: Handler<ElicitationResult>,
    pub on_waiting_dismiss: Handler<ElicitationWaitingDismissAction>,
}

/// The abort effect both dialogs run (CC `ElicitationDialog.tsx:193-209`,
/// `:1323-1337`): `true` on the one render that first sees the request's
/// signal aborted, at mount when it already was or once the abort wakes the
/// dialog. A different signal re-arms it, as the effect's `[signal]`
/// dependency reruns it: the REPL keys the dialog by `server:request id`, and
/// a later request with the same key keeps this instance. Re-arming drops the
/// previous signal's listener, as the effect's cleanup removes it, so an
/// earlier request's signal cannot answer the current one.
///
/// The listener runs on whichever thread aborts, so it only wakes the
/// dialog; the state changes inside `use_future`, on the render loop
/// (Contract C forbids a cross-thread `State::set`). The verdict reads the
/// signal itself after the listener is in place, so an abort between the two
/// is not missed.
fn use_signal_abort(hooks: &mut Hooks, signal: &crate::tool::AbortController) -> bool {
    let wake_channel = hooks.use_const(|| std::sync::Arc::new(async_channel::unbounded::<()>()));
    let wakes = wake_channel.1.clone();
    let mut woken = hooks.use_state(|| 0u64);
    hooks.use_future(async move {
        while wakes.recv().await.is_ok() {
            woken.set(woken.get().wrapping_add(1));
        }
    });
    // The signal the listener is on, its listener, and whether its abort has
    // been handled.
    let mut armed = hooks.use_ref(|| {
        None::<(
            crate::tool::AbortController,
            crate::tool::AbortListener,
            bool,
        )>
    });
    let rearm = !armed
        .read()
        .as_ref()
        .is_some_and(|(armed_signal, _, _)| armed_signal.same_identity(signal));
    if rearm {
        let wake = wake_channel.0.clone();
        let listener = signal.add_abort_listener(move |_| {
            let _ = wake.try_send(());
        });
        armed.set(Some((signal.clone(), listener, false)));
    }
    if !signal.is_aborted() {
        return false;
    }
    match armed.write().as_mut() {
        Some((_, _, handled)) if !*handled => {
            *handled = true;
            true
        }
        _ => false,
    }
}

/// Maps to: CC `ElicitationDialog(...)` dispatcher.
#[component]
pub fn ElicitationDialog(
    props: &mut ElicitationDialogProps,
    _hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let Some(event) = props.event.clone() else {
        return element!(View(width: 0u32, height: 0u32)).into_any();
    };
    let on_response = props.on_response.clone();
    let on_waiting_dismiss = props.on_waiting_dismiss.clone();
    match &event.params {
        ElicitationRequestParams::Url { .. } => element! {
            ElicitationURLDialog(
                event: Some(event),
                on_response: on_response,
                on_waiting_dismiss: on_waiting_dismiss,
            )
        }
        .into_any(),
        ElicitationRequestParams::Form { .. } => element! {
            ElicitationFormDialog(event: Some(event), on_response: on_response)
        }
        .into_any(),
    }
}

#[derive(Default, Props)]
struct ElicitationFormDialogProps {
    event: Option<ElicitationRequestEvent>,
    on_response: Handler<ElicitationResult>,
}

/// Maps to: CC `ElicitationFormDialog(...)` rendering and accept/decline flow.
#[component]
fn ElicitationFormDialog(
    props: &mut ElicitationFormDialogProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let Some(event) = props.event.clone() else {
        return element!(View(width: 0u32, height: 0u32)).into_any();
    };
    let focused_button = hooks.use_state(|| ElicitationButton::Accept);
    let mut pending_response = hooks.use_state(|| Option::<ElicitationResult>::None);

    let (message, fields) = match &event.params {
        ElicitationRequestParams::Form {
            message,
            requested_schema,
        } => (message.clone(), form_fields_from_schema(requested_schema)),
        _ => (String::new(), Vec::new()),
    };

    hooks.use_terminal_events({
        let mut focused_button = focused_button;
        let mut pending_response = pending_response;
        let fields = fields.clone();
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match code {
                KeyCode::Left | KeyCode::Right => {
                    focused_button.set(if focused_button.get() == ElicitationButton::Accept {
                        ElicitationButton::Decline
                    } else {
                        ElicitationButton::Accept
                    });
                }
                KeyCode::Enter => {
                    let action = if focused_button.get() == ElicitationButton::Accept {
                        ElicitationAction::Accept
                    } else {
                        ElicitationAction::Decline
                    };
                    pending_response.set(Some(ElicitationResult {
                        action,
                        content: (action == ElicitationAction::Accept)
                            .then(|| default_form_content(&fields))
                            .flatten(),
                    }));
                }
                _ => {}
            }
        }
    });

    // CC `:193-209`: the request's signal aborting answers it with a cancel.
    if use_signal_abort(&mut hooks, &event.signal) {
        pending_response.set(Some(ElicitationResult::new(ElicitationAction::Cancel)));
    }

    let response = { pending_response.read().clone() };
    if let Some(response) = response {
        pending_response.set(None);
        (props.on_response)(response);
    }

    let rows = fields
        .iter()
        .enumerate()
        .flat_map(|(index, field)| {
            let has_value = field.value.is_some();
            let marker = if has_value {
                figures::get().tick.to_string()
            } else if field.is_required {
                "*".to_string()
            } else {
                " ".to_string()
            };
            let value = field
                .value
                .as_ref()
                .map(|value| match value {
                    Value::String(value) => value.clone(),
                    _ => value.to_string(),
                })
                .or_else(|| get_format_hint(&field.schema))
                .unwrap_or_else(|| "not set".to_string());
            let pointer = if index == 0 { figures::get().pointer } else { " " };
            let mut out = vec![
                element! {
                    View(gap: 1u32) {
                        Text(content: pointer.to_string(), color: theme.suggestion, wrap: TextWrap::NoWrap)
                        Text(content: marker, color: if has_value { theme.success } else if field.is_required { theme.error } else { theme.text }, wrap: TextWrap::NoWrap)
                        Text(content: format!("{}: ", field.title), weight: if index == 0 { Weight::Bold } else { Weight::Normal }, wrap: TextWrap::NoWrap)
                        Text(content: value, dim: field.value.is_none(), italic: field.value.is_none(), wrap: TextWrap::NoWrap)
                    }
                }
                .into_any(),
            ];
            if let Some(description) = &field.description {
                out.push(
                    element! {
                        View(margin_left: 6u32) {
                            Text(content: description.clone(), dim: true, wrap: TextWrap::NoWrap)
                        }
                    }
                    .into_any(),
                );
            }
            out
        })
        .collect::<Vec<_>>();

    let accept_focused = focused_button.get() == ElicitationButton::Accept;
    let decline_focused = focused_button.get() == ElicitationButton::Decline;

    element! {
        Dialog(
            title: format!("MCP server “{}” requests your input", event.server_name),
            subtitle: Some(format!("\n{message}")),
            color: Some(theme.permission),
            on_cancel: move |_| pending_response.set(Some(ElicitationResult::new(ElicitationAction::Cancel))),
            input_guide: Some("Esc to cancel · ↑↓ navigate · ←→ switch".to_string()),
        ) {
            View(flex_direction: FlexDirection::Column) {
                #(rows)
                View(gap: 1u32) {
                    Text(content: if accept_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.success, wrap: TextWrap::NoWrap)
                    Text(content: " Accept  ".to_string(), color: if accept_focused { theme.success } else { theme.text }, weight: if accept_focused { Weight::Bold } else { Weight::Normal }, dim: !accept_focused, wrap: TextWrap::NoWrap)
                    Text(content: if decline_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.error, wrap: TextWrap::NoWrap)
                    Text(content: " Decline".to_string(), color: if decline_focused { theme.error } else { theme.text }, weight: if decline_focused { Weight::Bold } else { Weight::Normal }, dim: !decline_focused, wrap: TextWrap::NoWrap)
                }
            }
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct ElicitationURLDialogProps {
    event: Option<ElicitationRequestEvent>,
    on_response: Handler<ElicitationResult>,
    on_waiting_dismiss: Handler<ElicitationWaitingDismissAction>,
}

/// Maps to: CC `ElicitationURLDialog(...)` prompt/waiting phases.
#[component]
fn ElicitationURLDialog(
    props: &mut ElicitationURLDialogProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let Some(event) = props.event.clone() else {
        return element!(View(width: 0u32, height: 0u32)).into_any();
    };
    let phase = hooks.use_state(|| UrlDialogPhase::Prompt);
    let focused_button = hooks.use_state(|| ElicitationButton::Accept);
    let mut pending_response = hooks.use_state(|| Option::<ElicitationResult>::None);
    let mut pending_waiting_dismiss =
        hooks.use_state(|| Option::<ElicitationWaitingDismissAction>::None);

    let (message, url) = match &event.params {
        ElicitationRequestParams::Url { message, url, .. } => (message.clone(), url.clone()),
        _ => (String::new(), String::new()),
    };
    let url_parts = split_url_for_display(&url);
    let waiting_state = event.waiting_state.clone();
    let show_cancel = waiting_state
        .as_ref()
        .is_some_and(|state| state.show_cancel);

    hooks.use_terminal_events({
        let mut phase = phase;
        let mut focused_button = focused_button;
        let mut pending_response = pending_response;
        let mut pending_waiting_dismiss = pending_waiting_dismiss;
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match (phase.get(), code) {
                (UrlDialogPhase::Prompt, KeyCode::Left | KeyCode::Right) => {
                    focused_button.set(if focused_button.get() == ElicitationButton::Accept {
                        ElicitationButton::Decline
                    } else {
                        ElicitationButton::Accept
                    });
                }
                (UrlDialogPhase::Prompt, KeyCode::Enter) => {
                    if focused_button.get() == ElicitationButton::Accept {
                        pending_response
                            .set(Some(ElicitationResult::new(ElicitationAction::Accept)));
                        phase.set(UrlDialogPhase::Waiting);
                        focused_button.set(ElicitationButton::Open);
                    } else {
                        pending_response
                            .set(Some(ElicitationResult::new(ElicitationAction::Decline)));
                    }
                }
                (UrlDialogPhase::Waiting, KeyCode::Left | KeyCode::Right) => {
                    let next = match (focused_button.get(), show_cancel) {
                        (ElicitationButton::Open, _) => ElicitationButton::Action,
                        (ElicitationButton::Action, true) => ElicitationButton::Cancel,
                        (ElicitationButton::Action, false) => ElicitationButton::Open,
                        (ElicitationButton::Cancel, _) => ElicitationButton::Open,
                        _ => ElicitationButton::Open,
                    };
                    focused_button.set(next);
                }
                (UrlDialogPhase::Waiting, KeyCode::Enter) => match focused_button.get() {
                    ElicitationButton::Cancel => {
                        pending_waiting_dismiss.set(Some(ElicitationWaitingDismissAction::Cancel))
                    }
                    ElicitationButton::Action => {
                        pending_waiting_dismiss.set(Some(if show_cancel {
                            ElicitationWaitingDismissAction::Retry
                        } else {
                            ElicitationWaitingDismissAction::Dismiss
                        }))
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    });

    if event.completed && phase.get() == UrlDialogPhase::Waiting {
        pending_waiting_dismiss.set(Some(if show_cancel {
            ElicitationWaitingDismissAction::Retry
        } else {
            ElicitationWaitingDismissAction::Dismiss
        }));
    }
    // CC `:1323-1337`: the signal aborting dismisses the waiting phase with a
    // cancel, or answers the prompt with one.
    if use_signal_abort(&mut hooks, &event.signal) {
        if phase.get() == UrlDialogPhase::Waiting {
            pending_waiting_dismiss.set(Some(ElicitationWaitingDismissAction::Cancel));
        } else {
            pending_response.set(Some(ElicitationResult::new(ElicitationAction::Cancel)));
        }
    }
    let response = { pending_response.read().clone() };
    if let Some(response) = response {
        pending_response.set(None);
        (props.on_response)(response);
    }
    if let Some(action) = pending_waiting_dismiss.get() {
        pending_waiting_dismiss.set(None);
        (props.on_waiting_dismiss)(action);
    }

    if phase.get() == UrlDialogPhase::Waiting {
        let action_label = waiting_state
            .as_ref()
            .map(|state| state.action_label.clone())
            .unwrap_or_else(|| "Continue without waiting".to_string());
        let open_focused = focused_button.get() == ElicitationButton::Open;
        let action_focused = focused_button.get() == ElicitationButton::Action;
        let cancel_focused = focused_button.get() == ElicitationButton::Cancel;
        return element! {
            Dialog(
                title: format!("MCP server “{}” — waiting for completion", event.server_name),
                subtitle: Some(format!("\n{message}")),
                color: Some(theme.permission),
                on_cancel: move |_| pending_waiting_dismiss.set(Some(ElicitationWaitingDismissAction::Cancel)),
                input_guide: Some("Esc to cancel · ←→ switch".to_string()),
            ) {
                View(flex_direction: FlexDirection::Column) {
                    View {
                        Text(content: url_parts.before_domain.clone(), wrap: TextWrap::NoWrap)
                        Text(content: url_parts.domain.clone(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: url_parts.after_domain.clone(), wrap: TextWrap::NoWrap)
                    }
                    Text(content: "Waiting for the server to confirm completion…".to_string(), dim: true, italic: true, wrap: TextWrap::NoWrap)
                    View(gap: 1u32) {
                        Text(content: if open_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.success, wrap: TextWrap::NoWrap)
                        Text(content: " Reopen URL  ".to_string(), color: if open_focused { theme.success } else { theme.text }, weight: if open_focused { Weight::Bold } else { Weight::Normal }, dim: !open_focused, wrap: TextWrap::NoWrap)
                        Text(content: if action_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.success, wrap: TextWrap::NoWrap)
                        Text(content: format!(" {action_label}"), color: if action_focused { theme.success } else { theme.text }, weight: if action_focused { Weight::Bold } else { Weight::Normal }, dim: !action_focused, wrap: TextWrap::NoWrap)
                        #(if show_cancel { Some(element! {
                            Fragment {
                                Text(content: " ".to_string(), wrap: TextWrap::NoWrap)
                                Text(content: if cancel_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.error, wrap: TextWrap::NoWrap)
                                Text(content: " Cancel".to_string(), color: if cancel_focused { theme.error } else { theme.text }, weight: if cancel_focused { Weight::Bold } else { Weight::Normal }, dim: !cancel_focused, wrap: TextWrap::NoWrap)
                            }
                        }) } else { None })
                    }
                }
            }
        }
        .into_any();
    }

    let accept_focused = focused_button.get() == ElicitationButton::Accept;
    let decline_focused = focused_button.get() == ElicitationButton::Decline;
    element! {
        Dialog(
            title: format!("MCP server “{}” wants to open a URL", event.server_name),
            subtitle: Some(format!("\n{message}")),
            color: Some(theme.permission),
            on_cancel: move |_| pending_response.set(Some(ElicitationResult::new(ElicitationAction::Cancel))),
            input_guide: Some("Esc to cancel · ←→ switch".to_string()),
        ) {
            View(flex_direction: FlexDirection::Column) {
                View {
                    Text(content: url_parts.before_domain, wrap: TextWrap::NoWrap)
                    Text(content: url_parts.domain, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                    Text(content: url_parts.after_domain, wrap: TextWrap::NoWrap)
                }
                View(gap: 1u32) {
                    Text(content: if accept_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.success, wrap: TextWrap::NoWrap)
                    Text(content: " Accept  ".to_string(), color: if accept_focused { theme.success } else { theme.text }, weight: if accept_focused { Weight::Bold } else { Weight::Normal }, dim: !accept_focused, wrap: TextWrap::NoWrap)
                    Text(content: if decline_focused { figures::get().pointer.to_string() } else { " ".to_string() }, color: theme.error, wrap: TextWrap::NoWrap)
                    Text(content: " Decline".to_string(), color: if decline_focused { theme.error } else { theme.text }, weight: if decline_focused { Weight::Bold } else { Weight::Normal }, dim: !decline_focused, wrap: TextWrap::NoWrap)
                }
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn form_event() -> ElicitationRequestEvent {
        form_event_with_signal(crate::tool::AbortController::default())
    }

    fn form_event_with_signal(signal: crate::tool::AbortController) -> ElicitationRequestEvent {
        ElicitationRequestEvent::new(
            "docs",
            "1",
            ElicitationRequestParams::Form {
                message: "Enter profile".to_string(),
                requested_schema: serde_json::json!({
                    "type": "object",
                    "required": ["email"],
                    "properties": {
                        "email": {
                            "type": "string",
                            "title": "Email",
                            "description": "Work email",
                            "format": "email",
                            "default": "user@example.com"
                        }
                    }
                }),
            },
            signal,
            Arc::new(|_| {}),
        )
    }

    fn url_event() -> ElicitationRequestEvent {
        url_event_with_signal(crate::tool::AbortController::default())
    }

    fn url_event_with_signal(signal: crate::tool::AbortController) -> ElicitationRequestEvent {
        ElicitationRequestEvent::new(
            "docs",
            "2",
            ElicitationRequestParams::Url {
                message: "Authorize docs".to_string(),
                url: "https://example.com/auth?x=1".to_string(),
                elicitation_id: Some("elicit-1".to_string()),
            },
            signal,
            Arc::new(|_| {}),
        )
    }

    /// CC's split (`ElicitationDialog.tsx:1339-1350`) under Node 24 and Bun:
    /// the highlighted part is the real host, also when a `\` or userinfo
    /// puts another name in front of it.
    #[test]
    fn split_url_for_display_highlights_domain_like_official_dialog() {
        for (url, before, domain, after) in [
            (
                "https://example.com/auth?x=1",
                "https://",
                "example.com",
                "/auth?x=1",
            ),
            (
                "https://evil.com\\@trusted.com/",
                "https://",
                "evil.com",
                "\\@trusted.com/",
            ),
            (
                "https://trusted.com@evil.com/x",
                "https://trusted.com@",
                "evil.com",
                "/x",
            ),
            (
                "https://EXAMPLE.com/a",
                "https://EXAMPLE.com/",
                "example.com",
                "AMPLE.com/a",
            ),
            ("not a url", "", "not a url", ""),
            ("mailto:x@y.z", "", "", "mailto:x@y.z"),
            ("https://a.b/a.b", "https://", "a.b", "/a.b"),
        ] {
            assert_eq!(
                split_url_for_display(url),
                UrlParts {
                    before_domain: before.to_string(),
                    domain: domain.to_string(),
                    after_domain: after.to_string(),
                },
                "{url}"
            );
        }
    }

    #[test]
    fn elicitation_form_dialog_renders_official_title_fields_and_buttons() {
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ElicitationDialog(event: Some(form_event()))
            }
        }
        .render(Some(120))
        .to_string();

        assert!(
            text.contains("MCP server “docs” requests your input"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Enter profile"), "canvas=\n{text}");
        assert!(text.contains("Email:"), "canvas=\n{text}");
        assert!(text.contains("Work email"), "canvas=\n{text}");
        assert!(text.contains("Accept"), "canvas=\n{text}");
        assert!(text.contains("Decline"), "canvas=\n{text}");
    }

    #[test]
    fn elicitation_url_dialog_renders_prompt_and_domain() {
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ElicitationDialog(event: Some(url_event()))
            }
        }
        .render(Some(120))
        .to_string();

        assert!(
            text.contains("MCP server “docs” wants to open a URL"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Authorize docs"), "canvas=\n{text}");
        assert!(text.contains("example.com"), "canvas=\n{text}");
        assert!(text.contains("Accept"), "canvas=\n{text}");
        assert!(text.contains("Decline"), "canvas=\n{text}");
    }

    #[test]
    fn elicitation_form_enter_emits_accept_with_default_content() {
        let responses = Arc::new(Mutex::new(Vec::<ElicitationResult>::new()));
        let responses_for_handler = Arc::clone(&responses);
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ElicitationDialog(
                    event: Some(form_event()),
                    on_response: move |response| responses_for_handler.lock().expect("responses mutex").push(response),
                )
            }
        }
        .into_any();
        play_keys(
            app,
            (120, 24),
            KeyBatch::all_at_once(vec![key(KeyCode::Enter)]),
        );
        assert_eq!(
            responses.lock().expect("responses mutex").as_slice(),
            &[ElicitationResult {
                action: ElicitationAction::Accept,
                content: Some(serde_json::json!({"email":"user@example.com"})),
            }]
        );
    }

    /// The key [`AbortOnKey`] aborts its signal on; neither dialog binds it.
    const ABORT_KEY: KeyCode = KeyCode::F(23);

    #[derive(Default, Props)]
    struct AbortOnKeyProps {
        signal: Option<crate::tool::AbortController>,
    }

    /// Aborts `signal` on [`ABORT_KEY`], as the request's signal aborts when
    /// the server cancels it while the dialog is open.
    #[component]
    fn AbortOnKey(props: &AbortOnKeyProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let signal = props.signal.clone();
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event
                && key.code == ABORT_KEY
                && key.kind == KeyEventKind::Press
                && let Some(signal) = &signal
            {
                signal.abort();
            }
        });
        element!(View)
    }

    /// Plays `batches` against the dialog for `event`, an [`AbortOnKey`] on
    /// the event's signal beside it, and returns its responses and waiting
    /// dismissals in order.
    fn play_with_abort_key(
        event: ElicitationRequestEvent,
        batches: Vec<KeyBatch>,
    ) -> (Vec<ElicitationResult>, Vec<ElicitationWaitingDismissAction>) {
        let responses = Arc::new(Mutex::new(Vec::<ElicitationResult>::new()));
        let dismissals = Arc::new(Mutex::new(Vec::<ElicitationWaitingDismissAction>::new()));
        let responses_for_handler = Arc::clone(&responses);
        let dismissals_for_handler = Arc::clone(&dismissals);
        let signal = event.signal.clone();
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(flex_direction: FlexDirection::Column) {
                    ElicitationDialog(
                        event: Some(event),
                        on_response: move |response| responses_for_handler.lock().expect("responses mutex").push(response),
                        on_waiting_dismiss: move |action| dismissals_for_handler.lock().expect("dismissals mutex").push(action),
                    )
                    AbortOnKey(signal: Some(signal))
                }
            }
        }
        .into_any();
        play_keys(app, (120, 24), batches);
        let responses = responses.lock().expect("responses mutex").clone();
        let dismissals = dismissals.lock().expect("dismissals mutex").clone();
        (responses, dismissals)
    }

    /// CC `:193-209`: a form request whose signal aborted before the dialog
    /// mounted is cancelled at mount, once.
    #[test]
    fn elicitation_form_cancels_at_mount_when_its_signal_has_aborted() {
        let signal = crate::tool::AbortController::default();
        signal.abort();
        let (responses, dismissals) =
            play_with_abort_key(form_event_with_signal(signal), Vec::new());
        assert_eq!(
            responses,
            [ElicitationResult::new(ElicitationAction::Cancel)]
        );
        assert_eq!(dismissals, []);
    }

    /// CC `:193-209`: the signal aborting while the form is open cancels it.
    #[test]
    fn elicitation_form_cancels_when_its_signal_aborts() {
        let (responses, dismissals) = play_with_abort_key(
            form_event_with_signal(crate::tool::AbortController::default()),
            KeyBatch::all_at_once(vec![key(ABORT_KEY)]),
        );
        assert_eq!(
            responses,
            [ElicitationResult::new(ElicitationAction::Cancel)]
        );
        assert_eq!(dismissals, []);
    }

    /// CC `:1323-1337`: in the prompt phase the abort answers with a cancel,
    /// at mount or later.
    #[test]
    fn elicitation_url_prompt_cancels_when_its_signal_aborts() {
        let aborted = crate::tool::AbortController::default();
        aborted.abort();
        let (responses, dismissals) =
            play_with_abort_key(url_event_with_signal(aborted), Vec::new());
        assert_eq!(
            responses,
            [ElicitationResult::new(ElicitationAction::Cancel)]
        );
        assert_eq!(dismissals, []);

        let (responses, dismissals) = play_with_abort_key(
            url_event_with_signal(crate::tool::AbortController::default()),
            KeyBatch::all_at_once(vec![key(ABORT_KEY)]),
        );
        assert_eq!(
            responses,
            [ElicitationResult::new(ElicitationAction::Cancel)]
        );
        assert_eq!(dismissals, []);
    }

    /// CC `:1323-1337`: once the user accepted and the dialog waits, the
    /// abort dismisses the waiting phase with a cancel instead of answering
    /// again.
    #[test]
    fn elicitation_url_waiting_dismisses_with_cancel_when_its_signal_aborts() {
        let (responses, dismissals) = play_with_abort_key(
            url_event_with_signal(crate::tool::AbortController::default()),
            KeyBatch::each(vec![key(KeyCode::Enter), key(ABORT_KEY)]),
        );
        assert_eq!(
            responses,
            [ElicitationResult::new(ElicitationAction::Accept)]
        );
        assert_eq!(dismissals, [ElicitationWaitingDismissAction::Cancel]);
    }

    /// The key [`AbortFromThreadAfterRender`] starts its abort on.
    const THREAD_ABORT_KEY: KeyCode = KeyCode::F(20);

    /// Once a key press of [`THREAD_ABORT_KEY`] has it render, aborts
    /// `signal` from a new thread. Placed after the dialog, it renders after
    /// the dialog in that pass and changes no state of its own, so nothing
    /// but the abort itself can bring the dialog to render again.
    #[component]
    fn AbortFromThreadAfterRender(
        props: &AbortOnKeyProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut requested = hooks.use_state(|| false);
        let mut started = hooks.use_ref(|| false);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event
                && key.code == THREAD_ABORT_KEY
                && key.kind == KeyEventKind::Press
            {
                requested.set(true);
            }
        });
        if requested.get()
            && !started.get()
            && let Some(signal) = props.signal.clone()
        {
            started.set(true);
            std::thread::spawn(move || signal.abort());
        }
        element!(View)
    }

    #[derive(Default, Props)]
    struct AnswersHostProps {
        event: Option<ElicitationRequestEvent>,
        answers: Option<Arc<Mutex<Vec<ElicitationAction>>>>,
    }

    /// The dialog, its answers shown as text so a frame shows each one, and
    /// an [`AbortFromThreadAfterRender`] on the request's signal.
    #[component]
    fn AnswersHost(props: &AnswersHostProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let shown = hooks.use_state(Vec::<ElicitationAction>::new);
        let answers = props.answers.clone().expect("answers");
        let signal = props.event.as_ref().map(|event| event.signal.clone());
        let text = format!("answers={:?}", *shown.read());
        element! {
            View(flex_direction: FlexDirection::Column) {
                ElicitationDialog(
                    event: props.event.clone(),
                    on_response: move |response: ElicitationResult| {
                        answers.lock().unwrap().push(response.action);
                        let mut shown = shown;
                        let mut next = shown.read().clone();
                        next.push(response.action);
                        shown.set(next);
                    },
                )
                Text(content: text)
                AbortFromThreadAfterRender(signal: signal)
            }
        }
    }

    /// CC `:193-209` with the abort arriving from another thread while the
    /// dialog is idle, as a cancelled request's does: the abort alone wakes
    /// the dialog, and it cancels once.
    #[test]
    fn elicitation_form_cancels_when_its_signal_aborts_on_another_thread() {
        let answers = Arc::new(Mutex::new(Vec::new()));
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                AnswersHost(
                    event: Some(form_event_with_signal(crate::tool::AbortController::default())),
                    answers: Some(Arc::clone(&answers)),
                )
            }
        }
        .into_any();
        play_keys(
            app,
            (120, 24),
            vec![
                KeyBatch::new(vec![key(THREAD_ABORT_KEY)]),
                KeyBatch::after("answers=[Cancel]", Vec::new()),
            ],
        );
        assert_eq!(
            answers.lock().unwrap().as_slice(),
            [ElicitationAction::Cancel]
        );
    }

    /// Moves [`SameKeyHost`] to its next request.
    const NEXT_REQUEST_KEY: KeyCode = KeyCode::F(22);
    /// Aborts [`SameKeyHost`]'s first request's signal.
    const ABORT_FIRST_KEY: KeyCode = KeyCode::F(21);

    #[derive(Default, Props)]
    struct SameKeyHostProps {
        events: Vec<ElicitationRequestEvent>,
        responses: Option<Arc<Mutex<Vec<ElicitationAction>>>>,
        first_signal: Option<crate::tool::AbortController>,
    }

    /// Shows `events[i]` under one key, moving to the next on
    /// [`NEXT_REQUEST_KEY`], as the REPL shows the next queued request whose
    /// server and request id match the last one's (`REPL.tsx:6461-6466`).
    #[component]
    fn SameKeyHost(props: &SameKeyHostProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut index = hooks.use_state(|| 0usize);
        let first_signal = props.first_signal.clone();
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event
                && key.kind == KeyEventKind::Press
            {
                if key.code == NEXT_REQUEST_KEY {
                    index.set(index.get() + 1);
                } else if key.code == ABORT_FIRST_KEY
                    && let Some(signal) = &first_signal
                {
                    signal.abort();
                }
            }
        });
        let event = props.events[index.get().min(props.events.len() - 1)].clone();
        let responses = props.responses.clone().expect("responses");
        element! {
            View {
                ElicitationDialog(
                    key: "docs:1".to_string(),
                    event: Some(event),
                    on_response: move |response: ElicitationResult| responses.lock().unwrap().push(response.action),
                )
            }
        }
    }

    /// Plays `batches` against two form requests shown under one key, an
    /// [`AbortOnKey`] on the second's signal, and returns the answers.
    fn play_same_key(
        first: crate::tool::AbortController,
        second: crate::tool::AbortController,
        batches: Vec<KeyBatch>,
    ) -> Vec<ElicitationAction> {
        let responses = Arc::new(Mutex::new(Vec::<ElicitationAction>::new()));
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(flex_direction: FlexDirection::Column) {
                    SameKeyHost(
                        events: vec![form_event_with_signal(first.clone()), form_event_with_signal(second.clone())],
                        responses: Some(Arc::clone(&responses)),
                        first_signal: Some(first),
                    )
                    AbortOnKey(signal: Some(second))
                }
            }
        }
        .into_any();
        play_keys(app, (120, 24), batches);
        let answers = responses.lock().unwrap().clone();
        answers
    }

    /// CC `:193-209` reruns the effect on the next request's `signal`: a
    /// request shown in the instance a cancelled one with the same key left
    /// behind still cancels when its own signal aborts.
    #[test]
    fn a_request_reusing_a_cancelled_requests_key_cancels_on_its_own_signal() {
        let first = crate::tool::AbortController::default();
        first.abort();
        let answers = play_same_key(
            first,
            crate::tool::AbortController::default(),
            KeyBatch::each(vec![key(NEXT_REQUEST_KEY), key(ABORT_KEY)]),
        );
        assert_eq!(
            answers,
            [ElicitationAction::Cancel, ElicitationAction::Cancel]
        );
    }

    /// The same after an answered request.
    #[test]
    fn a_request_reusing_an_answered_requests_key_cancels_on_its_own_signal() {
        let answers = play_same_key(
            crate::tool::AbortController::default(),
            crate::tool::AbortController::default(),
            KeyBatch::each(vec![
                key(KeyCode::Enter),
                key(NEXT_REQUEST_KEY),
                key(ABORT_KEY),
            ]),
        );
        assert_eq!(
            answers,
            [ElicitationAction::Accept, ElicitationAction::Cancel]
        );
    }

    /// CC's effect cleanup removed the first signal's listener when the
    /// signal changed: the answered first request's signal aborting later
    /// does not cancel the request now shown.
    #[test]
    fn an_earlier_requests_signal_does_not_cancel_the_request_reusing_its_key() {
        let answers = play_same_key(
            crate::tool::AbortController::default(),
            crate::tool::AbortController::default(),
            KeyBatch::each(vec![
                key(KeyCode::Enter),
                key(NEXT_REQUEST_KEY),
                key(ABORT_FIRST_KEY),
            ]),
        );
        assert_eq!(answers, [ElicitationAction::Accept]);
    }

    #[test]
    fn elicitation_url_accept_enters_waiting_and_emits_accept_without_opening_browser() {
        let responses = Arc::new(Mutex::new(Vec::<ElicitationResult>::new()));
        let responses_for_handler = Arc::clone(&responses);
        let app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ElicitationDialog(
                    event: Some(url_event()),
                    on_response: move |response| responses_for_handler.lock().expect("responses mutex").push(response),
                )
            }
        }
        .into_any();
        let played = play_keys(
            app,
            (120, 24),
            KeyBatch::all_at_once(vec![key(KeyCode::Enter)]),
        );
        let last = played
            .frames
            .last()
            .expect("the run drew a frame")
            .to_string();
        assert!(last.contains("waiting for completion"), "canvas=\n{last}");
        assert!(last.contains("Skip confirmation"), "canvas=\n{last}");
        assert_eq!(
            responses.lock().expect("responses mutex").as_slice(),
            &[ElicitationResult::new(ElicitationAction::Accept)]
        );
    }
}
