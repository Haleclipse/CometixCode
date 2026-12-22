//! Maps to: CC `components/mcp/ElicitationDialog.tsx`.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
use crate::components::text_input::TextInput;
use crate::constants::figures;
use crate::context::overlay_context::OverlayRegistration;
use crate::hooks::use_notify_after_timeout::use_notify_after_timeout;
use crate::hooks::use_text_input::ink_input_for_key;
use crate::services::mcp::elicitation_handler::{
    ElicitationAction, ElicitationRequestEvent, ElicitationRequestParams, ElicitationResult,
    ElicitationWaitingDismissAction,
};
use crate::tool::AbortController;
use crate::utils::js_date::{parse_date, short_time_zone_name};
use crate::utils::mcp::elicitation_validation::{
    get_enum_label, get_enum_values, get_multi_select_label, get_multi_select_values,
    is_date_time_schema, is_enum_schema, is_multi_select_enum_schema, validate_elicitation_input,
    validate_elicitation_input_async,
};
use crate::utils::string_utils::{JsTrim, plural};
use crate::utils::theme::Theme;
use crate::utils::zod::{js_string, js_to_boolean};
use iocraft::prelude::*;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// CC `:45-46` `isTextField`. A string enum counts too; the callers that mean
/// a field typed into ask `isEnumSchema` as well.
fn is_text_field(schema: &Value) -> bool {
    matches!(
        schema.get("type").and_then(Value::as_str),
        Some("string" | "number" | "integer")
    )
}

/// CC `:48-49` `RESOLVING_SPINNER_CHARS`.
const RESOLVING_SPINNER_CHARS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Maps to: CC `:62-79` `ResolvingSpinner`: the glyph of a field being read
/// as a date, one column wide like the marks it stands in for, with a timer
/// of its own.
#[component]
fn ResolvingSpinner(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let warning = theme.warning;
    let mut frame = hooks.use_state(|| 0usize);
    hooks.use_interval(
        move || frame.set((frame.get() + 1) % RESOLVING_SPINNER_CHARS.len()),
        Some(Duration::from_millis(80)),
    );
    element! {
        Text(content: RESOLVING_SPINNER_CHARS[frame.get()], color: warning)
    }
}

/// Maps to: CC `:82-120` `formatDateDisplay`: a date for reading, the ISO text
/// staying what is submitted. The words are Node's; Bun writes ` at ` for the
/// comma before the time.
///
/// Text that is no date reads back as it is. `new Date` decides, not zod, so a
/// field marked invalid can show a date too; the oldest forms it takes
/// (`march 5`) read back here, as [`parse_date`] does not take them.
fn format_date_display(iso_value: &str, schema: &Value) -> String {
    let Some(date) = parse_date(iso_value) else {
        return iso_value.to_string();
    };
    if schema.get("format").and_then(Value::as_str) == Some("date-time") {
        let local = date.with_timezone(&chrono::Local);
        return format!(
            "{} {}",
            local.format("%a, %b %-d, %Y, %-I:%M %p"),
            short_time_zone_name(&local)
        );
    }
    // date-only: parse as local date to avoid timezone shift
    let parts = iso_value.split('-').collect::<Vec<_>>();
    let [year, month, day] = parts.as_slice() else {
        return iso_value.to_string();
    };
    // `Number('15T14:30')` is NaN, and the date it makes says so.
    let (Ok(year), Ok(month), Ok(day)) = (year.parse(), month.parse(), day.parse::<u64>()) else {
        return "Invalid Date".to_string();
    };
    chrono::NaiveDate::from_ymd_opt(year, month, 1)
        .and_then(|first| first.checked_add_days(chrono::Days::new(day.saturating_sub(1))))
        .map_or_else(
            || iso_value.to_string(),
            |local| local.format("%a, %b %-d, %Y").to_string(),
        )
}

/// An element of CC's `schemaFields` (`:211-218`).
#[derive(Clone, Debug, PartialEq)]
struct SchemaField {
    name: String,
    schema: Value,
    is_required: bool,
}

/// CC `requestedSchema.required ?? []`.
fn required_fields(requested_schema: &Value) -> Vec<String> {
    requested_schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// CC `:211-218` `schemaFields`, in `Object.entries` order.
fn schema_fields(requested_schema: &Value) -> Vec<SchemaField> {
    let required = required_fields(requested_schema);
    let Some(properties) = requested_schema
        .get("properties")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    crate::utils::process_env::ecmascript_object_entries(properties)
        .into_iter()
        .map(|(name, schema)| SchemaField {
            is_required: required.iter().any(|required| required == name),
            name: name.to_string(),
            schema: schema.clone(),
        })
        .collect()
}

/// CC `:154-171`: the fields' defaults.
fn initial_form_values(schema_fields: &[SchemaField]) -> Map<String, Value> {
    schema_fields
        .iter()
        .filter_map(|field| Some((field.name.clone(), field.schema.get("default")?.clone())))
        .collect()
}

/// CC `:173-191`: what is wrong with the defaults.
fn initial_validation_errors(schema_fields: &[SchemaField]) -> HashMap<String, String> {
    schema_fields
        .iter()
        .filter(|field| is_text_field(&field.schema))
        .filter_map(|field| {
            let default = js_string(field.schema.get("default")?);
            let error = validate_elicitation_input(&default, &field.schema).error?;
            (!error.is_empty()).then(|| (field.name.clone(), error))
        })
        .collect()
}

/// CC `:413` and `:774`, the error a value clears.
const REQUIRED_ERROR: &str = "This field is required";

/// CC `:318-337`, `:664-682`: the message for a multi-select with too few or
/// too many values. `minItems` does not hold for an optional field left
/// empty.
fn multi_select_error(schema: &Value, selected: usize, is_required: bool) -> Option<String> {
    let bound = |key: &str| schema.get(key).and_then(Value::as_u64);
    if let Some(min) = bound("minItems")
        && (selected as u64) < min
        && (selected > 0 || is_required)
    {
        return Some(format!(
            "Select at least {min} {}",
            plural(min as usize, "item", None)
        ));
    }
    if let Some(max) = bound("maxItems")
        && selected as u64 > max
    {
        return Some(format!(
            "Select at most {max} {}",
            plural(max as usize, "item", None)
        ));
    }
    None
}

/// The strings of a multi-select's value.
fn selected_values(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// CC `resolveAbortRef` (`:248`) with the cleanup that aborts what is still
/// running when the dialog goes (`:254-272`; its timers go with the
/// component's hooks): iocraft has no unmount effect, the hook holding it
/// drops with the component.
#[derive(Clone, Default)]
struct ResolveAborts(Arc<Mutex<HashMap<String, AbortController>>>);

impl ResolveAborts {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, AbortController>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct ResolveAbortsCleanup(ResolveAborts);

impl Hook for ResolveAbortsCleanup {}

impl Drop for ResolveAbortsCleanup {
    fn drop(&mut self) {
        for (_, controller) in self.0.lock().drain() {
            controller.abort();
        }
    }
}

/// A date being read as natural language.
struct ResolveRequest {
    field_name: String,
    schema: Value,
    raw_value: String,
    controller: AbortController,
}

/// CC `:340` `direction`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Up,
    Down,
}

/// The dialog's `useState`s and refs (CC `:151-252`). Each is a handle, so a
/// handler sees what the key before it left; CC's handlers see their own
/// render's values, and where that shows they say so.
#[derive(Clone, Copy)]
struct FormState {
    /// `None` while a field has the focus.
    focused_button: State<Option<ElicitationButton>>,
    form_values: State<Map<String, Value>>,
    validation_errors: State<HashMap<String, String>>,
    current_field_index: State<Option<usize>>,
    text_input_value: State<String>,
    text_input_cursor_offset: State<usize>,
    resolving_fields: State<HashSet<String>>,
    expanded_accordion: State<Option<String>>,
    accordion_option_index: State<usize>,
    /// CC `dateDebounceRef`: the timer that may still fire. Clearing it moves
    /// on to the next number.
    date_debounce: Ref<u64>,
    /// CC `enumTypeaheadRef`: the letters typed and when the last one was;
    /// the timer that would empty them is the next letter's look at the time.
    enum_typeahead: Ref<(String, Option<Instant>)>,
    /// The key being handled edited the text. TextInput takes a key first, so
    /// this tells a Backspace that emptied the field from one on an empty
    /// field.
    text_edited: Ref<bool>,
}

impl FormState {
    /// CC `:397-417` `setField`.
    fn set_field(mut self, field_name: &str, value: Option<Value>) {
        let has_value = value.is_some();
        {
            let mut form_values = self.form_values.write();
            match value {
                Some(value) => {
                    form_values.insert(field_name.to_string(), value);
                }
                None => {
                    form_values.shift_remove(field_name);
                }
            }
        }
        // Clear "required" error when a value is provided
        let is_required_error = self
            .validation_errors
            .read()
            .get(field_name)
            .is_some_and(|error| error == REQUIRED_ERROR);
        if has_value && is_required_error {
            self.update_validation_error(field_name, None);
        }
    }

    /// CC `:419-429` `updateValidationError`.
    fn update_validation_error(mut self, field_name: &str, error: Option<String>) {
        let error = error.filter(|error| !error.is_empty());
        if self.validation_errors.read().get(field_name) == error.as_ref() {
            return;
        }
        let mut validation_errors = self.validation_errors.write();
        match error {
            Some(error) => {
                validation_errors.insert(field_name.to_string(), error);
            }
            None => {
                validation_errors.remove(field_name);
            }
        }
    }

    /// CC `:431-437` `unsetField`.
    fn unset_field(mut self, field_name: &str) {
        self.set_field(field_name, None);
        self.update_validation_error(field_name, None);
        self.text_input_value.set(String::new());
        self.text_input_cursor_offset.set(0);
    }

    /// CC `:439-470` `commitTextField`.
    fn commit_text_field(self, field_name: &str, schema: &Value, value: &str) {
        if value.js_trim().is_empty() {
            let is_plain_string = schema.get("type").and_then(Value::as_str) == Some("string")
                && schema.get("format").is_none();
            if !is_plain_string {
                // Empty input for non-plain-string types means unset
                self.unset_field(field_name);
            } else if self.form_values.read().contains_key(field_name) {
                // Empty plain string — keep or unset depending on whether it was set
                self.set_field(field_name, Some(Value::String(String::new())));
            }
            return;
        }

        let validation = validate_elicitation_input(value, schema);
        let committed = validation
            .value
            .unwrap_or_else(|| Value::String(value.to_string()));
        self.set_field(field_name, Some(committed));
        self.update_validation_error(field_name, validation.error);
    }

    /// CC `:576-587` `runTypeahead`: the first label the letters typed within
    /// two seconds of each other begin.
    fn run_typeahead(mut self, input: &str, labels: &[String]) -> Option<usize> {
        let mut typeahead = self.enum_typeahead.write();
        let (buffer, last_key) = &mut *typeahead;
        if last_key.is_some_and(|at| at.elapsed() >= Duration::from_secs(2)) {
            buffer.clear();
        }
        *last_key = Some(Instant::now());
        buffer.push_str(&input.to_lowercase());
        labels
            .iter()
            .position(|label| label.starts_with(buffer.as_str()))
    }

    /// CC `clearTimeout(dateDebounceRef.current)`, and the number a new timer
    /// answers to.
    fn next_date_debounce(mut self) -> u64 {
        let next = self.date_debounce.get().wrapping_add(1);
        self.date_debounce.set(next);
        next
    }

    /// CC `:472-531` `resolveFieldAsync`: starts `resolve`, which runs
    /// [`Self::finish_resolving`].
    fn resolve_field_async(
        mut self,
        aborts: &ResolveAborts,
        resolve: &Handler<ResolveRequest>,
        field: &SchemaField,
        raw_value: String,
    ) {
        let controller = AbortController::default();
        // Abort any existing resolution for this field
        let existing = aborts.lock().insert(field.name.clone(), controller.clone());
        if let Some(existing) = existing {
            existing.abort();
        }
        self.resolving_fields.write().insert(field.name.clone());
        resolve(ResolveRequest {
            field_name: field.name.clone(),
            schema: field.schema.clone(),
            raw_value,
            controller,
        });
    }

    /// `validateElicitationInputAsync`, and what its answer changes.
    async fn finish_resolving(mut self, request: ResolveRequest, aborts: ResolveAborts) {
        let ResolveRequest {
            field_name,
            schema,
            raw_value,
            controller,
        } = request;
        let result = match crate::utils::process_runtime::runtime_handle_for_detached_work() {
            Some(runtime) => {
                let (raw_value, controller) = (raw_value.clone(), controller.clone());
                runtime
                    .spawn(async move {
                        validate_elicitation_input_async(&raw_value, &schema, &controller).await
                    })
                    .await
                    .ok()
            }
            None => None,
        };
        // By name, as CC: the end of a resolution that a newer one aborted
        // takes the newer one's entry and spinner with it.
        aborts.lock().remove(&field_name);
        self.resolving_fields.write().remove(&field_name);
        let Some(result) = result else {
            return;
        };
        if controller.is_aborted() {
            return;
        }

        if let Some(value) = result.value.filter(|_| result.is_valid) {
            let iso_text = js_string(&value);
            self.set_field(&field_name, Some(value));
            self.update_validation_error(&field_name, None);
            // Only replace if the field is still showing the raw input
            let shows_raw_value = *self.text_input_value.read() == raw_value;
            if shows_raw_value {
                self.text_input_cursor_offset.set(iso_text.len());
                self.text_input_value.set(iso_text);
            }
        } else {
            // Keep raw text, show validation error
            self.update_validation_error(&field_name, result.error);
        }
    }
}

/// The scope CC's handlers close over (`:140-286`): the fields, the state,
/// and what a handler starts or answers with.
#[derive(Clone)]
struct FormDialog {
    requested_schema: Arc<Value>,
    schema_fields: Arc<Vec<SchemaField>>,
    state: FormState,
    aborts: ResolveAborts,
    /// Runs [`FormState::finish_resolving`].
    resolve: Handler<ResolveRequest>,
    /// CC's 2 s `setTimeout` (`:551-562`): its number, field and text.
    debounce_date: Handler<(u64, SchemaField, String)>,
    /// The answer, given on the render that follows: the dialog takes no key
    /// after it, as CC's has unmounted.
    pending_response: State<Option<ElicitationResult>>,
}

impl FormDialog {
    /// CC `:276-279` `currentField`.
    fn current_field(&self) -> Option<&SchemaField> {
        self.schema_fields
            .get(self.state.current_field_index.get()?)
    }

    /// CC `:280-286` `isEditingTextField`: a text field with the focus is
    /// being edited, with no Enter to begin.
    fn is_editing_text_field(&self) -> bool {
        self.state.focused_button.get().is_none()
            && self
                .current_field()
                .is_some_and(|field| is_text_field(&field.schema) && !is_enum_schema(&field.schema))
    }

    /// The first answer stands: a later key of the same read cannot change it.
    fn respond(&self, response: ElicitationResult) {
        let mut pending_response = self.pending_response;
        let has_answered = pending_response.read().is_some();
        if !has_answered {
            pending_response.set(Some(response));
        }
    }

    /// CC `:292-308` `syncTextInput`.
    fn sync_text_input(&self, field_index: usize) {
        let mut state = self.state;
        let Some(field) = self.schema_fields.get(field_index) else {
            return;
        };
        if is_text_field(&field.schema) && !is_enum_schema(&field.schema) {
            let text = state
                .form_values
                .read()
                .get(&field.name)
                .map(js_string)
                .unwrap_or_default();
            state.text_input_cursor_offset.set(text.len());
            state.text_input_value.set(text);
        }
    }

    /// CC `:310-338` `validateMultiSelect`.
    fn validate_multi_select(&self, field: &SchemaField) {
        let selected = selected_values(self.state.form_values.read().get(&field.name)).len();
        self.state.update_validation_error(
            &field.name,
            multi_select_error(&field.schema, selected, field.is_required),
        );
    }

    /// CC `:340-395` `handleNavigation`, over the fields, Accept and Decline.
    fn handle_navigation(&self, direction: Direction) {
        let mut state = self.state;
        // Collapse accordion and validate on navigate away
        if let Some(field) = self.current_field() {
            if is_multi_select_enum_schema(&field.schema) {
                self.validate_multi_select(field);
                state.expanded_accordion.set(None);
            } else if is_enum_schema(&field.schema) {
                state.expanded_accordion.set(None);
            }
        }

        // Commit current text field before navigating away
        if self.is_editing_text_field()
            && let Some(field) = self.current_field()
        {
            // CC's handler still has the errors from before this commit.
            let had_error = self.has_validation_error(&field.name);
            let text = state.text_input_value.read().clone();
            state.commit_text_field(&field.name, &field.schema, &text);

            // Cancel any pending debounce — we're resolving now on navigate-away
            state.next_date_debounce();

            // For date/datetime fields that failed sync validation, try async NL parsing
            if is_date_time_schema(&field.schema) && !text.js_trim().is_empty() && had_error {
                state.resolve_field_async(&self.aborts, &self.resolve, field, text);
            }
        }

        // Fields + accept + decline
        let field_count = self.schema_fields.len();
        let item_count = field_count + 2;
        let index = state
            .current_field_index
            .get()
            .or(match state.focused_button.get() {
                Some(ElicitationButton::Accept) => Some(field_count),
                Some(ElicitationButton::Decline) => Some(field_count + 1),
                _ => None,
            });
        let next_index = index.map_or(0, |index| {
            let step = match direction {
                Direction::Up => item_count - 1,
                Direction::Down => 1,
            };
            (index + step) % item_count
        });
        if next_index < field_count {
            state.current_field_index.set(Some(next_index));
            state.focused_button.set(None);
            self.sync_text_input(next_index);
        } else {
            state.current_field_index.set(None);
            state.focused_button.set(Some(if next_index == field_count {
                ElicitationButton::Accept
            } else {
                ElicitationButton::Decline
            }));
            state.text_input_value.set(String::new());
        }
    }

    fn has_validation_error(&self, field_name: &str) -> bool {
        self.state.validation_errors.read().contains_key(field_name)
    }

    /// CC `:533-565` `handleTextInputChange`; the input has set its text.
    fn handle_text_input_change(&self, new_value: String) {
        let mut state = self.state;
        state.text_edited.set(true);
        let Some(field) = self.current_field() else {
            return;
        };
        // Commit immediately on each keystroke (sync validation)
        //
        // CC's handler still has the errors the last keystroke left, so the
        // first character of a date starts no timer.
        let had_error = self.has_validation_error(&field.name);
        state.commit_text_field(&field.name, &field.schema, &new_value);

        // For date/datetime fields, debounce async NL parsing after 2s of inactivity
        let timer = state.next_date_debounce();
        if is_date_time_schema(&field.schema) && !new_value.js_trim().is_empty() && had_error {
            (self.debounce_date)((timer, field.clone(), new_value));
        }
    }

    /// CC `:895-907` `validateRequired`.
    fn validate_required(&self) -> bool {
        let form_values = self.state.form_values.read();
        required_fields(&self.requested_schema)
            .iter()
            .all(|field_name| match form_values.get(field_name) {
                None | Some(Value::Null) => false,
                Some(Value::String(text)) => !text.is_empty(),
                Some(Value::Array(values)) => !values.is_empty(),
                Some(_) => true,
            })
    }

    /// CC `:766-790`, Enter on Accept.
    fn accept(&self) {
        let mut state = self.state;
        let is_valid = self.validate_required() && state.validation_errors.read().is_empty();
        if is_valid {
            // As `JSON.stringify` writes an object's keys.
            let content =
                crate::utils::process_env::ecmascript_object_entries(&*state.form_values.read())
                    .into_iter()
                    .map(|(name, value)| (name.to_string(), value.clone()))
                    .collect::<Map<_, _>>();
            self.respond(ElicitationResult {
                action: ElicitationAction::Accept,
                content: Some(Value::Object(content)),
            });
            return;
        }
        // Show "required" validation errors on missing fields
        let missing = {
            let form_values = state.form_values.read();
            required_fields(&self.requested_schema)
                .into_iter()
                .filter(|field_name| !form_values.contains_key(field_name))
                .collect::<Vec<_>>()
        };
        let first_bad_index = self.schema_fields.iter().position(|field| {
            missing.contains(&field.name) || self.has_validation_error(&field.name)
        });
        for field_name in &missing {
            state.update_validation_error(field_name, Some(REQUIRED_ERROR.to_string()));
        }
        if let Some(index) = first_bad_index {
            state.current_field_index.set(Some(index));
            state.focused_button.set(None);
            self.sync_text_input(index);
        }
    }

    /// CC `:638-656`, `:719-735`: the option with the focus moves, and past
    /// either end the list closes. `false` for a key that is no movement.
    fn move_in_accordion(&self, code: KeyCode, option_count: usize) -> bool {
        let mut state = self.state;
        let index = state.accordion_option_index.get();
        match code {
            KeyCode::Up if index == 0 => state.expanded_accordion.set(None),
            KeyCode::Up => state.accordion_option_index.set(index - 1),
            KeyCode::Down if index + 1 >= option_count => {
                state.expanded_accordion.set(None);
                self.handle_navigation(Direction::Down);
            }
            KeyCode::Down => state.accordion_option_index.set(index + 1),
            _ => return false,
        }
        true
    }

    /// CC `:623-704`, an expanded multi-select.
    fn multi_select_accordion_input(
        &self,
        field: &SchemaField,
        code: KeyCode,
        input: &str,
    ) -> bool {
        let mut state = self.state;
        let values = get_multi_select_values(&field.schema);
        let selected = selected_values(state.form_values.read().get(&field.name));
        let focused = values.get(state.accordion_option_index.get()).cloned();
        let collapses = matches!(code, KeyCode::Left | KeyCode::Esc)
            || code == KeyCode::Up && state.accordion_option_index.get() == 0;
        if collapses {
            state.expanded_accordion.set(None);
            self.validate_multi_select(field);
            return true;
        }
        if self.move_in_accordion(code, values.len()) {
            return true;
        }
        if input == " " {
            if let Some(option_value) = focused {
                let new_selected = if selected.contains(&option_value) {
                    selected
                        .into_iter()
                        .filter(|value| *value != option_value)
                        .collect::<Vec<_>>()
                } else {
                    [selected, vec![option_value]].concat()
                };
                let count = new_selected.len();
                state.set_field(&field.name, (count > 0).then(|| Value::from(new_selected)));
                state.update_validation_error(
                    &field.name,
                    multi_select_error(&field.schema, count, field.is_required),
                );
            }
            return true;
        }
        if code == KeyCode::Enter {
            // Check (not toggle) the focused item, then collapse and advance
            //
            // CC sets the value first, but the count its navigation validates
            // is still its own render's: the item just checked does not count,
            // so a required field answered this way reads `Select at least 1
            // item`. Navigating before setting gives the same.
            state.expanded_accordion.set(None);
            self.handle_navigation(Direction::Down);
            if let Some(option_value) = focused.filter(|value| !selected.contains(value)) {
                state.set_field(
                    &field.name,
                    Some(Value::from([selected, vec![option_value]].concat())),
                );
            }
            return true;
        }
        if input.is_empty() {
            return false;
        }
        let labels = values
            .iter()
            .map(|value| get_multi_select_label(&field.schema, value).to_lowercase())
            .collect::<Vec<_>>();
        if let Some(index) = state.run_typeahead(input, &labels) {
            state.accordion_option_index.set(index);
        }
        true
    }

    /// CC `:706-763`, an expanded single-select.
    fn enum_accordion_input(&self, field: &SchemaField, code: KeyCode, input: &str) -> bool {
        let mut state = self.state;
        let values = get_enum_values(&field.schema);
        if matches!(code, KeyCode::Left | KeyCode::Esc) {
            state.expanded_accordion.set(None);
            return true;
        }
        if self.move_in_accordion(code, values.len()) {
            return true;
        }
        // Space: select and collapse. Enter also moves to the next field.
        if input == " " || code == KeyCode::Enter {
            if let Some(option_value) = values.get(state.accordion_option_index.get()) {
                state.set_field(&field.name, Some(Value::String(option_value.clone())));
            }
            state.expanded_accordion.set(None);
            if code == KeyCode::Enter {
                self.handle_navigation(Direction::Down);
            }
            return true;
        }
        if input.is_empty() {
            return false;
        }
        let labels = values
            .iter()
            .map(|value| get_enum_label(&field.schema, value).to_lowercase())
            .collect::<Vec<_>>();
        if let Some(index) = state.run_typeahead(input, &labels) {
            state.accordion_option_index.set(index);
        }
        true
    }

    /// CC `:609-893`, the dialog's `useInput`: `input` is what the key types.
    /// Returns whether the key did anything here.
    fn handle_input(&self, code: KeyCode, input: &str) -> bool {
        let mut state = self.state;
        let text_edited = state.text_edited.get();
        state.text_edited.set(false);

        // Text fields handle their own character input; we only intercept
        // navigation keys and backspace-on-empty here.
        let is_editing_text_field = self.is_editing_text_field();
        if is_editing_text_field
            && !matches!(
                code,
                KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Backspace
            )
        {
            return false;
        }

        let is_expanded = state.expanded_accordion.read().is_some();
        if is_expanded && let Some(field) = self.current_field() {
            if is_multi_select_enum_schema(&field.schema) {
                return self.multi_select_accordion_input(field, code, input);
            }
            if is_enum_schema(&field.schema) {
                return self.enum_accordion_input(field, code, input);
            }
        }

        // Accept / Decline buttons
        match (code, state.focused_button.get()) {
            (KeyCode::Enter, Some(ElicitationButton::Accept)) => {
                self.accept();
                return true;
            }
            (KeyCode::Enter, Some(ElicitationButton::Decline)) => {
                self.respond(ElicitationResult::new(ElicitationAction::Decline));
                return true;
            }
            _ => {}
        }

        // Up/Down navigation
        if matches!(code, KeyCode::Up | KeyCode::Down) {
            // Reset enum typeahead when leaving a field
            state.enum_typeahead.set((String::new(), None));
            self.handle_navigation(if code == KeyCode::Up {
                Direction::Up
            } else {
                Direction::Down
            });
            return true;
        }

        // Left/Right to switch between Accept and Decline buttons
        if let Some(focused) = state.focused_button.get()
            && matches!(code, KeyCode::Left | KeyCode::Right)
        {
            state
                .focused_button
                .set(Some(if focused == ElicitationButton::Accept {
                    ElicitationButton::Decline
                } else {
                    ElicitationButton::Accept
                }));
            return true;
        }

        let Some(field) = self.current_field() else {
            return false;
        };
        let value = state.form_values.read().get(&field.name).cloned();

        // Boolean: Space to toggle, Enter to move on
        if field.schema.get("type").and_then(Value::as_str) == Some("boolean") {
            if input == " " {
                let toggled = value.is_none_or(|value| !js_to_boolean(&value));
                state.set_field(&field.name, Some(Value::Bool(toggled)));
            } else if code == KeyCode::Enter {
                self.handle_navigation(Direction::Down);
            } else if code == KeyCode::Backspace && value.is_some() {
                state.unset_field(&field.name);
            } else if !input.is_empty() {
                // y/n typeahead
                let labels = ["yes".to_string(), "no".to_string()];
                if let Some(index) = state.run_typeahead(input, &labels) {
                    state.set_field(&field.name, Some(Value::Bool(index == 0)));
                }
            } else {
                return false;
            }
            return true;
        }

        // Enum or multi-select (collapsed) — accordion style
        let is_enum = is_enum_schema(&field.schema);
        if is_enum || is_multi_select_enum_schema(&field.schema) {
            // Single-select focuses on the current value; multi-select starts at 0.
            let (labels, start_index) = if is_enum {
                let values = get_enum_values(&field.schema);
                let start_index = value
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|value| values.iter().position(|option| option == value))
                    .unwrap_or(0);
                let labels = values
                    .iter()
                    .map(|value| get_enum_label(&field.schema, value).to_lowercase())
                    .collect::<Vec<_>>();
                (labels, start_index)
            } else {
                let labels = get_multi_select_values(&field.schema)
                    .iter()
                    .map(|value| get_multi_select_label(&field.schema, value).to_lowercase())
                    .collect::<Vec<_>>();
                (labels, 0)
            };
            if code == KeyCode::Enter {
                self.handle_navigation(Direction::Down);
            } else if code == KeyCode::Backspace && value.is_some() {
                state.unset_field(&field.name);
            } else if code == KeyCode::Right {
                state.expanded_accordion.set(Some(field.name.clone()));
                state.accordion_option_index.set(start_index);
            } else if !input.is_empty() {
                // Typeahead: expand and jump to matching option
                if let Some(index) = state.run_typeahead(input, &labels) {
                    state.expanded_accordion.set(Some(field.name.clone()));
                    state.accordion_option_index.set(index);
                }
            } else {
                return false;
            }
            return true;
        }

        // Backspace: text fields when empty
        if code == KeyCode::Backspace && is_editing_text_field && !text_edited {
            let is_empty = state.text_input_value.read().is_empty();
            if is_empty {
                state.unset_field(&field.name);
                return true;
            }
        }

        // Text field Enter is handled by TextInput's onSubmit
        false
    }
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

/// CC `:925-937` `scrollWindow`: the fields shown, around the one with the
/// focus. With the buttons focused, pin to end.
fn scroll_window(
    total: usize,
    max_visible_fields: usize,
    current_field_index: Option<usize>,
) -> (usize, usize) {
    if total <= max_visible_fields {
        return (0, total);
    }
    let focus_index = current_field_index.unwrap_or(total - 1);
    let start = focus_index.saturating_sub(max_visible_fields / 2);
    let end = (start + max_visible_fields).min(total);
    // Adjust start if we hit the bottom
    (end.saturating_sub(max_visible_fields), end)
}

fn styled(text: impl ToString, color: Option<Color>, bold: bool) -> StyledSegment {
    let mut segment = StyledSegment::new(text);
    segment.styles.color = color;
    segment.styles.bold = bold.then_some(true);
    segment
}

/// CC's `<Text dimColor italic>not set</Text>`.
fn not_set(theme: &Theme) -> StyledSegment {
    let mut segment = styled("not set", Some(theme.inactive), false);
    segment.styles.italic = Some(true);
    segment
}

/// A dialog button (CC `:1266-1287`): its pointer, then its name, bold in the
/// button's colour with the focus and dim without. The buttons are one text
/// here, so a narrow terminal wraps between them; CC's texts shrink one by
/// one.
fn button(name: &str, is_focused: bool, color: Color, theme: &Theme) -> [StyledSegment; 2] {
    let pointer = if is_focused {
        figures::get().pointer
    } else {
        " "
    };
    let name_color = if is_focused { color } else { theme.inactive };
    [
        styled(pointer, Some(color), false),
        styled(name, Some(name_color), is_focused),
    ]
}

/// CC `:1266-1287`, `:1521-1542`: the two buttons that answer a request.
fn accept_or_decline(focused: Option<ElicitationButton>, theme: &Theme) -> Vec<StyledSegment> {
    [
        button(
            " Accept  ",
            focused == Some(ElicitationButton::Accept),
            theme.success,
            theme,
        ),
        button(
            " Decline",
            focused == Some(ElicitationButton::Decline),
            theme.error,
            theme,
        ),
    ]
    .concat()
}

impl FormDialog {
    /// One field of CC `:942-1219` `renderFormFields`.
    fn render_field(&self, index: usize, columns: usize, theme: &Theme) -> AnyElement<'static> {
        let state = self.state;
        let figures = figures::get();
        let field = &self.schema_fields[index];
        let SchemaField {
            name,
            schema,
            is_required,
        } = field;
        let is_active =
            state.current_field_index.get() == Some(index) && state.focused_button.get().is_none();
        let value = state.form_values.read().get(name).cloned();
        let has_value = value
            .as_ref()
            .is_some_and(|value| value.as_array().is_none_or(|values| !values.is_empty()));
        let error = state.validation_errors.read().get(name).cloned();
        let is_resolving = state.resolving_fields.read().contains(name);

        // Checkbox: spinner → ⚠ error → ✔ set → * required → space
        let checkbox = if is_resolving {
            element! { ResolvingSpinner }.into_any()
        } else {
            let (mark, color) = if error.is_some() {
                (figures.warning, Some(theme.error))
            } else if has_value && is_active {
                (figures.tick, Some(theme.success))
            } else if has_value {
                (figures.tick, Some(theme.inactive))
            } else if *is_required {
                ("*", Some(theme.error))
            } else {
                (" ", None)
            };
            element! { Text(content: mark, color: color) }.into_any()
        };

        // Selection color matches field status
        let selection_color = if error.is_some() {
            theme.error
        } else if has_value {
            theme.success
        } else if *is_required {
            theme.error
        } else {
            theme.suggestion
        };
        let active_color = is_active.then_some(selection_color);

        let title = schema
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .unwrap_or(name);

        // The value portion, and the open list's options: mark, its colour, label
        let is_multi_select = is_multi_select_enum_schema(schema);
        let is_enum = !is_multi_select && is_enum_schema(schema);
        let is_expanded =
            is_active && state.expanded_accordion.read().as_deref() == Some(name.as_str());
        let mut options = Vec::<(&'static str, bool, String)>::new();
        let mut value_segments = Vec::new();
        if is_multi_select || is_enum {
            let selected = if is_multi_select {
                selected_values(value.as_ref())
            } else {
                value
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .into_iter()
                    .collect()
            };
            let label_of = |value: &str| {
                if is_multi_select {
                    get_multi_select_label(schema, value)
                } else {
                    get_enum_label(schema, value)
                }
            };
            if is_expanded {
                value_segments.push(styled(
                    figures.triangle_down_small,
                    Some(theme.inactive),
                    false,
                ));
                let values = if is_multi_select {
                    get_multi_select_values(schema)
                } else {
                    get_enum_values(schema)
                };
                options.extend(values.iter().map(|value| {
                    let is_selected = selected.contains(value);
                    let mark = match (is_multi_select, is_selected) {
                        (true, true) => figures.checkbox_on,
                        (true, false) => figures.checkbox_off,
                        (false, true) => figures.radio_on,
                        (false, false) => figures.radio_off,
                    };
                    (mark, is_selected, label_of(value))
                }));
            } else {
                // Collapsed: ▸ arrow then the selected labels
                if is_active {
                    value_segments.push(styled(
                        format!("{} ", figures.triangle_right_small),
                        Some(theme.inactive),
                        false,
                    ));
                }
                value_segments.push(if has_value {
                    let labels = selected
                        .iter()
                        .map(|value| label_of(value))
                        .collect::<Vec<_>>();
                    styled(labels.join(", "), active_color, is_active)
                } else {
                    not_set(theme)
                });
            }
        } else if schema.get("type").and_then(Value::as_str) == Some("boolean") {
            let checkbox = if value.as_ref().is_some_and(js_to_boolean) {
                figures.checkbox_on
            } else {
                figures.checkbox_off
            };
            value_segments.push(match (is_active, has_value) {
                (true, true) => styled(checkbox, active_color, true),
                (true, false) => styled(checkbox, Some(theme.inactive), false),
                (false, true) => styled(checkbox, None, false),
                (false, false) => not_set(theme),
            });
        } else {
            let text = value.as_ref().map(js_string).unwrap_or_default();
            value_segments.push(if !has_value {
                not_set(theme)
            } else if is_date_time_schema(schema) {
                styled(format_date_display(&text, schema), None, false)
            } else {
                styled(text, None, false)
            });
        }

        let value_content = if is_active && self.is_editing_text_field() {
            let on_change = {
                let dialog = self.clone();
                move |new_value: String| dialog.handle_text_input_change(new_value)
            };
            // CC `:567-569` `handleTextInputSubmit`.
            let on_submit = {
                let dialog = self.clone();
                move |_: String| dialog.handle_navigation(Direction::Down)
            };
            element! {
                TextInput(
                    value: Some(state.text_input_value),
                    cursor_offset: Some(state.text_input_cursor_offset),
                    on_change: on_change,
                    on_submit: on_submit,
                    placeholder: Some("Type something…".to_string()),
                    columns: columns.saturating_sub(20).clamp(1, 60),
                    focus: true,
                    show_cursor: true,
                    // The dialog takes ↑, ↓ and Esc, which CC's input leaves
                    // to it.
                    select_navigation_passthrough: true,
                )
            }
            .into_any()
        } else {
            element! { Text(segments: Some(value_segments)) }.into_any()
        };

        let focused_option = state.accordion_option_index.get();
        let accordion_content = (!options.is_empty()).then(|| {
            element! {
                View(flex_direction: FlexDirection::Column, margin_left: 6u32) {
                    #(options.into_iter().enumerate().map(|(option_index, (mark, is_selected, label))| {
                        let is_focused = option_index == focused_option;
                        element! {
                            View(gap: 1u32) {
                                View(flex_shrink: 0.0f32) {
                                    Text(content: if is_focused { figures.pointer } else { " " }, color: theme.suggestion)
                                }
                                View(flex_shrink: 0.0f32) {
                                    Text(content: mark, color: is_selected.then_some(theme.success))
                                }
                                Text(
                                    content: label,
                                    color: is_focused.then_some(theme.suggestion),
                                    weight: if is_focused { Weight::Bold } else { Weight::Normal },
                                )
                            }
                        }
                    }))
                }
            }
        });
        let description = schema
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.is_empty())
            .map(str::to_string);
        let label = vec![
            styled(title, active_color, is_active),
            styled(": ", active_color, false),
        ];

        // Only the value shrinks in the row (PORTING `Ink row box holding
        // wrapping text`); the marks and the label keep their width. The key
        // gives each text field an input of its own as the window scrolls.
        element! {
            View(key: name.clone(), flex_direction: FlexDirection::Column) {
                View(gap: 1u32) {
                    View(flex_shrink: 0.0f32) {
                        Text(content: if is_active { figures.pointer } else { " " }, color: selection_color)
                    }
                    View(flex_shrink: 0.0f32) {
                        #(checkbox)
                    }
                    View {
                        View(flex_shrink: 0.0f32) {
                            Text(segments: Some(label))
                        }
                        #(value_content)
                    }
                }
                #(accordion_content)
                #(description.map(|description| element! {
                    View(margin_left: 6u32) {
                        Text(content: description, color: theme.inactive)
                    }
                }))
                View(margin_left: 6u32, height: 1u32) {
                    #(match error {
                        Some(error) => element! { Text(content: error, color: theme.error, italic: true) },
                        None => element! { Text(content: " ") },
                    })
                }
            }
        }
        .into_any()
    }
}

/// Maps to: CC `:140-1291` `ElicitationFormDialog`.
#[component]
fn ElicitationFormDialog(
    props: &mut ElicitationFormDialogProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let Some(event) = props.event.clone() else {
        return element!(View(width: 0u32, height: 0u32)).into_any();
    };
    let (message, requested_schema) = match &event.params {
        ElicitationRequestParams::Form {
            message,
            requested_schema,
        } => (message.clone(), requested_schema.clone()),
        _ => (String::new(), Value::Null),
    };
    let schema_fields = Arc::new(schema_fields(&requested_schema));
    let has_fields = !schema_fields.is_empty();
    // CC `:223-232`: the text starts from the first field's value if it's a text field
    let initial_text = schema_fields
        .first()
        .filter(|field| is_text_field(&field.schema))
        .and_then(|field| field.schema.get("default"))
        .map(js_string)
        .unwrap_or_default();

    let state = FormState {
        focused_button: hooks.use_state(|| (!has_fields).then_some(ElicitationButton::Accept)),
        form_values: hooks.use_state(|| initial_form_values(&schema_fields)),
        validation_errors: hooks.use_state(|| initial_validation_errors(&schema_fields)),
        current_field_index: hooks.use_state(|| has_fields.then_some(0)),
        text_input_cursor_offset: hooks.use_state(|| initial_text.len()),
        text_input_value: hooks.use_state(|| initial_text),
        resolving_fields: hooks.use_state(HashSet::new),
        expanded_accordion: hooks.use_state(|| None),
        accordion_option_index: hooks.use_state(|| 0),
        date_debounce: hooks.use_ref(|| 0),
        enum_typeahead: hooks.use_ref(|| (String::new(), None)),
        text_edited: hooks.use_ref(|| false),
    };
    // An edit no key came through for (a paste, Ctrl+C clearing the text) has
    // had its render.
    let mut text_edited = state.text_edited;
    text_edited.set(false);
    let mut pending_response = hooks.use_state(|| Option::<ElicitationResult>::None);

    let aborts = hooks
        .use_hook(|| ResolveAbortsCleanup(ResolveAborts::default()))
        .0
        .clone();
    let resolve = hooks.use_async_handler({
        let aborts = aborts.clone();
        move |request: ResolveRequest| state.finish_resolving(request, aborts.clone())
    });
    let debounce_date = hooks.use_async_handler({
        let (aborts, resolve) = (aborts.clone(), resolve.clone());
        move |(timer, field, new_value): (u64, SchemaField, String)| {
            let (aborts, resolve) = (aborts.clone(), resolve.clone());
            async move {
                futures_timer::Delay::new(Duration::from_secs(2)).await;
                if state.date_debounce.get() == timer {
                    state.resolve_field_async(&aborts, &resolve, &field, new_value);
                }
            }
        }
    });
    let dialog = FormDialog {
        requested_schema: Arc::new(requested_schema),
        schema_fields,
        state,
        aborts,
        resolve,
        debounce_date,
        pending_response,
    };

    // CC `:288` `useRegisterOverlay('elicitation')`.
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| OverlayRegistration::register(store, "elicitation"))
    });
    // CC `:289`.
    use_notify_after_timeout(
        &mut hooks,
        "Claude Code needs your input",
        "elicitation_dialog",
    );

    // CC `:589-607`: Esc while a field is focused cancels the dialog. It uses
    // the Settings context (escape-only, no 'n' key), Dialog's
    // Confirmation-context cancel being suppressed when a field is focused.
    let keybinding_runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        move || {
            state.current_field_index.get().is_some()
                && state.focused_button.get().is_none()
                && state.expanded_accordion.read().is_none()
        },
        {
            let dialog = dialog.clone();
            move || {
                // For text fields, revert uncommitted changes first
                if dialog.is_editing_text_field()
                    && let Some(index) = state.current_field_index.get()
                {
                    dialog.sync_text_input(index);
                    let mut cursor_offset = state.text_input_cursor_offset;
                    cursor_offset.set(0);
                }
                dialog.respond(ElicitationResult::new(ElicitationAction::Cancel));
                true
            }
        },
    );

    hooks.use_propagated_terminal_events({
        let dialog = dialog.clone();
        move |event| {
            let (code, input, modifiers) = match event.event() {
                TerminalEvent::Key(KeyEvent {
                    code,
                    kind,
                    modifiers,
                    ..
                }) if *kind != KeyEventKind::Release => {
                    (*code, ink_input_for_key(code, modifiers), *modifiers)
                }
                // `useInput` gets a paste as its text. A text field's input
                // has taken it before it comes here.
                TerminalEvent::Paste(text) => (KeyCode::Null, text.clone(), KeyModifiers::NONE),
                _ => return,
            };
            let has_answered = dialog.pending_response.read().is_some();
            if has_answered {
                return;
            }
            let handled = dialog.handle_input(code, &input);
            // A key with Ctrl or Alt may also be a binding of the screen's.
            if handled && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                event.stop_propagation();
            }
        }
    });

    // CC `:193-209`: the request's signal aborting answers it with a cancel.
    if use_signal_abort(&mut hooks, &event.signal) {
        dialog.respond(ElicitationResult::new(ElicitationAction::Cancel));
    }

    let response = { pending_response.read().clone() };
    if let Some(response) = response {
        pending_response.set(None);
        (props.on_response)(response);
    }

    let (columns, rows) = hooks.use_terminal_size();
    // CC `:909-923`: each field takes about three lines, the dialog's frame,
    // buttons and footer fourteen.
    const LINES_PER_FIELD: usize = 3;
    const DIALOG_OVERHEAD: usize = 14;
    let max_visible_fields =
        (usize::from(rows).saturating_sub(DIALOG_OVERHEAD) / LINES_PER_FIELD).max(2);
    let total = dialog.schema_fields.len();
    let (start, end) = scroll_window(total, max_visible_fields, state.current_field_index.get());
    let more = |figure: &str, count: usize, direction: &str| {
        element! {
            View(margin_left: 2u32) {
                Text(content: format!("{figure} {count} more {direction}"), color: theme.inactive)
            }
        }
    };
    let fields = (start..end)
        .map(|index| dialog.render_field(index, usize::from(columns), &theme))
        .collect::<Vec<_>>();

    let focused_button = state.focused_button.get();
    let is_expanded = state.expanded_accordion.read().is_some();
    let current_schema = dialog.current_field().map(|field| &field.schema);
    let is_field = |matches: fn(&Value) -> bool| current_schema.is_some_and(matches);
    let is_boolean =
        is_field(|schema| schema.get("type").and_then(Value::as_str) == Some("boolean"));
    let is_enum = is_field(is_enum_schema);
    let is_multi_select = is_field(is_multi_select_enum_schema);
    let hint = |shortcut: &str, action: &str| {
        element! {
            KeyboardShortcutHint(shortcut: shortcut.to_string(), action: action.to_string())
        }
    };
    let on_cancel = {
        let dialog = dialog.clone();
        move |_: ()| dialog.respond(ElicitationResult::new(ElicitationAction::Cancel))
    };

    element! {
        Dialog(
            title: format!("MCP server “{}” requests your input", event.server_name),
            subtitle: Some(format!("\n{message}")),
            color: Some(theme.permission),
            on_cancel: on_cancel,
            is_cancel_active: Some((current_schema.is_none() || focused_button.is_some()) && !is_expanded),
            input_guide_children: vec![element! {
                Byline {
                    ConfigurableShortcutHint(
                        action: "confirm:no".to_string(),
                        context: "Confirmation".to_string(),
                        fallback: "Esc".to_string(),
                        description: "cancel".to_string(),
                    )
                    #(hint("↑↓", "navigate"))
                    #(current_schema.map(|_| hint("Backspace", "unset")))
                    #(is_boolean.then(|| hint("Space", "toggle")))
                    #(is_enum.then(|| if is_expanded { hint("Space", "select") } else { hint("→", "expand") }))
                    #(is_multi_select.then(|| if is_expanded { hint("Space", "toggle") } else { hint("→", "expand") }))
                }
            }.into_any()],
        ) {
            View(flex_direction: FlexDirection::Column) {
                #((start > 0).then(|| more(figures::get().arrow_up, start, "above")))
                #(fields)
                #((end < total).then(|| more(figures::get().arrow_down, total - end, "below")))
                Text(segments: Some(accept_or_decline(focused_button, &theme)))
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

/// CC `void openBrowser(url)`.
fn open_url(url: String) {
    if let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() {
        runtime.spawn(async move {
            let _ = crate::utils::browser::open_browser(&url).await;
        });
    }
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

    // CC `:1312-1315`.
    use_notify_after_timeout(
        &mut hooks,
        "Claude Code needs your input",
        "elicitation_url_dialog",
    );
    // CC `:1316` `useRegisterOverlay('elicitation-url')`.
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| OverlayRegistration::register(store, "elicitation-url"))
    });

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
                        // CC `:1360-1366` `handleAccept`.
                        open_url(url.clone());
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
                    // waiting phase — cycle through buttons
                    let waiting_buttons: &[ElicitationButton] = if show_cancel {
                        &[
                            ElicitationButton::Open,
                            ElicitationButton::Action,
                            ElicitationButton::Cancel,
                        ]
                    } else {
                        &[ElicitationButton::Open, ElicitationButton::Action]
                    };
                    let count = waiting_buttons.len();
                    let index = waiting_buttons
                        .iter()
                        .position(|button| *button == focused_button.get())
                        .unwrap_or(0);
                    let step = if code == KeyCode::Right { 1 } else { count - 1 };
                    focused_button.set(waiting_buttons[(index + step) % count]);
                }
                (UrlDialogPhase::Waiting, KeyCode::Enter) => match focused_button.get() {
                    ElicitationButton::Open => open_url(url.clone()),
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
        let focused = focused_button.get();
        let mut buttons = [
            button(
                " Reopen URL  ",
                focused == ElicitationButton::Open,
                theme.success,
                &theme,
            ),
            button(
                &format!(" {action_label}"),
                focused == ElicitationButton::Action,
                theme.success,
                &theme,
            ),
        ]
        .concat();
        if show_cancel {
            buttons.push(StyledSegment::new(" "));
            buttons.extend(button(
                " Cancel",
                focused == ElicitationButton::Cancel,
                theme.error,
                &theme,
            ));
        }
        return element! {
            Dialog(
                title: format!("MCP server “{}” — waiting for completion", event.server_name),
                subtitle: Some(format!("\n{message}")),
                color: Some(theme.permission),
                on_cancel: move |_| pending_waiting_dismiss.set(Some(ElicitationWaitingDismissAction::Cancel)),
                input_guide: Some("Esc to cancel · ←→ to switch".to_string()),
            ) {
                View(flex_direction: FlexDirection::Column) {
                    // CC `:1436-1442`: one `<Text>` flow with the bold domain
                    // nested inside it, wrapping as Ink's default `wrap` does.
                    View(margin_bottom: 1u32) {
                        Text(
                            segments: Some({
                                let mut domain = StyledSegment::new(url_parts.domain.clone());
                                domain.styles.bold = Some(true);
                                vec![
                                    StyledSegment::new(url_parts.before_domain.clone()),
                                    domain,
                                    StyledSegment::new(url_parts.after_domain.clone()),
                                ]
                            }),
                            wrap: TextWrap::Wrap,
                        )
                    }
                    // CC `:1443-1447`: `<Text dimColor italic>`, default `wrap`.
                    View(margin_bottom: 1u32) {
                        Text(content: "Waiting for the server to confirm completion…".to_string(), color: theme.inactive, italic: true, wrap: TextWrap::Wrap)
                    }
                    Text(segments: Some(buttons))
                }
            }
        }
        .into_any();
    }

    element! {
        Dialog(
            title: format!("MCP server “{}” wants to open a URL", event.server_name),
            subtitle: Some(format!("\n{message}")),
            color: Some(theme.permission),
            on_cancel: move |_| pending_response.set(Some(ElicitationResult::new(ElicitationAction::Cancel))),
            input_guide: Some("Esc to cancel · ←→ to switch".to_string()),
        ) {
            View(flex_direction: FlexDirection::Column) {
                // CC `:1514-1520`: one `<Text>` flow with the bold domain
                // nested inside it, wrapping as Ink's default `wrap` does.
                View(margin_bottom: 1u32) {
                    Text(
                        segments: Some({
                            let mut domain = StyledSegment::new(url_parts.domain);
                            domain.styles.bold = Some(true);
                            vec![
                                StyledSegment::new(url_parts.before_domain),
                                domain,
                                StyledSegment::new(url_parts.after_domain),
                            ]
                        }),
                        wrap: TextWrap::Wrap,
                    )
                }
                Text(segments: Some(accept_or_decline(Some(focused_button.get()), &theme)))
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::store::AppStore;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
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
            // The form's text input adds to AppState's notifications.
            ContextProvider(value: Context::owned(AppStore::new(Default::default(), None))) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    AnswersHost(
                        event: Some(form_event_with_signal(crate::tool::AbortController::default())),
                        answers: Some(Arc::clone(&answers)),
                    )
                }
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

    /// The form's keys end to end: text goes to the field in focus, Space
    /// flips a boolean, Right opens a choice, and Enter picks from it and
    /// moves on (CC `ElicitationDialog.tsx:745-754`), here to Accept. Accept
    /// with a required field missing goes to that field instead
    /// (`:766-790`), and the last Accept submits every value once.
    #[test]
    fn a_form_filled_with_the_keyboard_submits_its_values_once_like_official() {
        let responses = Arc::new(Mutex::new(Vec::new()));
        let mut event = form_event_with_signal(crate::tool::AbortController::default());
        event.params = ElicitationRequestParams::Form {
            message: "Tell us about yourself".to_string(),
            requested_schema: serde_json::json!({
                "type": "object",
                "required": ["name", "level"],
                "properties": {
                    "name": {"type": "string", "title": "Name", "minLength": 2},
                    "agree": {"type": "boolean", "title": "Agree"},
                    "level": {"type": "string", "title": "Level",
                        "enum": ["low", "medium", "high"]}
                }
            }),
        };
        let answered = Arc::clone(&responses);
        let app = element! {
            ContextProvider(value: Context::owned(AppStore::new(Default::default(), None))) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ElicitationDialog(
                        event: Some(event),
                        on_response: move |response: ElicitationResult| {
                            answered.lock().unwrap().push(response);
                        },
                    )
                }
            }
        }
        .into_any();
        let keys = "Al"
            .chars()
            .map(|ch| key(KeyCode::Char(ch)))
            .chain([
                key(KeyCode::Down),
                key(KeyCode::Char(' ')),
                key(KeyCode::Down),
                // Past the empty choice to Accept, which comes back to it.
                key(KeyCode::Down),
                key(KeyCode::Enter),
                key(KeyCode::Right),
                key(KeyCode::Down),
                key(KeyCode::Enter),
                key(KeyCode::Enter),
            ])
            .collect();
        play_keys(app, (100, 40), KeyBatch::each(keys));
        assert_eq!(
            *responses.lock().unwrap(),
            [ElicitationResult {
                action: ElicitationAction::Accept,
                content: Some(serde_json::json!({"name": "Al", "agree": true, "level": "medium"})),
            }]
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
            ContextProvider(value: Context::owned(AppStore::new(Default::default(), None))) {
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

    /// CC's effect cleanup removed the first signal's listener when the
    /// signal changed: the answered first request's signal aborting later
    /// does not cancel the request now shown.
    #[test]
    fn an_earlier_requests_signal_does_not_cancel_the_request_reusing_its_key() {
        let answers = play_same_key(
            crate::tool::AbortController::default(),
            crate::tool::AbortController::default(),
            KeyBatch::each(vec![
                // From the field to Accept, then Accept.
                key(KeyCode::Enter),
                key(KeyCode::Enter),
                key(NEXT_REQUEST_KEY),
                key(ABORT_FIRST_KEY),
            ]),
        );
        assert_eq!(answers, [ElicitationAction::Accept]);
    }
}
