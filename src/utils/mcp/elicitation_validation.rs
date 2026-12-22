//! Elicitation form validation helpers.
//! Maps to: CC `utils/mcp/elicitationValidation.ts`.

use super::date_time_parser::{
    DateTimeFormat, looks_like_iso8601, parse_natural_language_date_time,
};
use crate::utils::string_utils::plural;
use crate::utils::zod::javascript_number_to_string;
use crate::utils::zod::regexes;
use serde_json::Value;

/// Maps to: CC `ValidationResult` in `utils/mcp/elicitationValidation.ts`.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidationResult {
    pub value: Option<Value>,
    pub is_valid: bool,
    pub error: Option<String>,
}

impl ValidationResult {
    fn valid(value: Value) -> Self {
        Self {
            value: Some(value),
            is_valid: true,
            error: None,
        }
    }

    fn invalid(error: impl Into<String>) -> Self {
        Self {
            value: None,
            is_valid: false,
            error: Some(error.into()),
        }
    }
}

fn schema_type(schema: &Value) -> Option<&str> {
    schema.get("type").and_then(Value::as_str)
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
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

fn const_title_array(value: Option<&Value>, key: &str) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get(key).and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Maps to: CC `isEnumSchema(...)`.
pub fn is_enum_schema(schema: &Value) -> bool {
    schema_type(schema) == Some("string")
        && (schema.get("enum").is_some() || schema.get("oneOf").is_some())
}

/// Maps to: CC `isMultiSelectEnumSchema(...)`.
pub fn is_multi_select_enum_schema(schema: &Value) -> bool {
    schema_type(schema) == Some("array")
        && schema.get("items").is_some_and(|items| {
            items.is_object() && (items.get("enum").is_some() || items.get("anyOf").is_some())
        })
}

/// Maps to: CC `getMultiSelectValues(...)`.
pub fn get_multi_select_values(schema: &Value) -> Vec<String> {
    let Some(items) = schema.get("items") else {
        return Vec::new();
    };
    if items.get("anyOf").is_some() {
        return const_title_array(items.get("anyOf"), "const");
    }
    string_array(items.get("enum"))
}

/// Maps to: CC `getMultiSelectLabels(...)`.
pub fn get_multi_select_labels(schema: &Value) -> Vec<String> {
    let Some(items) = schema.get("items") else {
        return Vec::new();
    };
    if items.get("anyOf").is_some() {
        return const_title_array(items.get("anyOf"), "title");
    }
    string_array(items.get("enum"))
}

/// Maps to: CC `getMultiSelectLabel(...)`.
pub fn get_multi_select_label(schema: &Value, value: &str) -> String {
    let values = get_multi_select_values(schema);
    let labels = get_multi_select_labels(schema);
    values
        .iter()
        .position(|candidate| candidate == value)
        .and_then(|idx| labels.get(idx).cloned())
        .unwrap_or_else(|| value.to_string())
}

/// Maps to: CC `getEnumValues(...)`.
pub fn get_enum_values(schema: &Value) -> Vec<String> {
    if schema.get("oneOf").is_some() {
        return const_title_array(schema.get("oneOf"), "const");
    }
    string_array(schema.get("enum"))
}

/// Maps to: CC `getEnumLabels(...)`.
pub fn get_enum_labels(schema: &Value) -> Vec<String> {
    if schema.get("oneOf").is_some() {
        return const_title_array(schema.get("oneOf"), "title");
    }
    // `enumNames ?? enum`.
    match schema.get("enumNames").filter(|names| !names.is_null()) {
        Some(names) => string_array(Some(names)),
        None => string_array(schema.get("enum")),
    }
}

/// Maps to: CC `getEnumLabel(...)`.
pub fn get_enum_label(schema: &Value, value: &str) -> String {
    let values = get_enum_values(schema);
    let labels = get_enum_labels(schema);
    values
        .iter()
        .position(|candidate| candidate == value)
        .and_then(|idx| labels.get(idx).cloned())
        .unwrap_or_else(|| value.to_string())
}

/// Maps to: CC `:187-188`, `:272-273` `formatNum`.
fn format_num(value: f64, is_integer_schema: bool) -> String {
    let text = javascript_number_to_string(value);
    if value.fract() == 0.0 && !is_integer_schema {
        format!("{text}.0")
    } else {
        text
    }
}

/// CC's `${bound} ${plural(bound, word)}`: a schema's length and item limits
/// may be any number, a fraction included.
pub(crate) fn counted(bound: f64, word: &str) -> String {
    let number = if bound == 1.0 { 1 } else { 2 };
    format!(
        "{} {}",
        javascript_number_to_string(bound),
        plural(number, word, None)
    )
}

fn number_range_message(schema: &Value, is_integer_schema: bool) -> String {
    let type_label = if is_integer_schema {
        "an integer"
    } else {
        "a number"
    };
    let minimum = schema.get("minimum").and_then(Value::as_f64);
    let maximum = schema.get("maximum").and_then(Value::as_f64);
    match (minimum, maximum) {
        (Some(min), Some(max)) => format!(
            "Must be {type_label} between {} and {}",
            format_num(min, is_integer_schema),
            format_num(max, is_integer_schema)
        ),
        (Some(min), None) => {
            format!(
                "Must be {type_label} >= {}",
                format_num(min, is_integer_schema)
            )
        }
        (None, Some(max)) => {
            format!(
                "Must be {type_label} <= {}",
                format_num(max, is_integer_schema)
            )
        }
        (None, None) => format!("Must be {type_label}"),
    }
}

/// CC `:155-177`: zod's `.email()`, `.date()` and `.datetime({ offset: true })`.
fn validate_string_format(value: &str, schema: &Value) -> Option<&'static str> {
    match schema.get("format").and_then(Value::as_str) {
        Some("email") if !regexes::is_email(value) => {
            Some("Must be a valid email address, e.g. user@example.com")
        }
        Some("date") if !regexes::is_date(value) => {
            Some("Must be a valid date, e.g. 2024-03-15, today, next Monday")
        }
        Some("date-time") if !regexes::is_datetime_with_offset(value) => {
            Some("Must be a valid date-time, e.g. 2024-03-15T14:30:00Z, tomorrow at 3pm")
        }
        _ => None,
    }
}

/// Maps to: CC `validateElicitationInput(...)`.
pub fn validate_elicitation_input(string_value: &str, schema: &Value) -> ValidationResult {
    if is_enum_schema(schema) {
        // CC `:136-142`: `z.never()` without a first value, else `z.enum`,
        // with zod's own messages.
        let values = get_enum_values(schema);
        if values.first().is_none_or(String::is_empty) {
            return ValidationResult::invalid("Invalid input: expected never, received string");
        }
        if values.iter().any(|value| value == string_value) {
            return ValidationResult::valid(Value::String(string_value.to_string()));
        }
        // zod turns the array into an object (`classic/schemas.ts:1493`) and
        // reads the values back: a repeated one is there once, integer-like
        // ones come first.
        let entries = values
            .into_iter()
            .map(|value| (value, ()))
            .collect::<indexmap::IndexMap<_, _>>();
        let expected = crate::utils::process_env::ecmascript_object_entries(&entries);
        let quoted = expected
            .iter()
            .map(|(value, _)| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join("|");
        return ValidationResult::invalid(if expected.len() == 1 {
            format!("Invalid input: expected {quoted}")
        } else {
            format!("Invalid option: expected one of {quoted}")
        });
    }

    match schema_type(schema) {
        Some("string") => {
            // CC `:143-181`: `.min` / `.max` count UTF-16 code units, zod
            // runs every check, and a failure is every issue's message joined
            // with '; ' (`:239-242`). `.url()` (format `uri`) rewrites the
            // value to its `href`, which is what `parseResult.data` returns.
            let length = string_value.encode_utf16().count() as f64;
            let mut issues = Vec::new();
            if let Some(min) = schema.get("minLength").and_then(Value::as_f64) {
                if length < min {
                    issues.push(format!("Must be at least {}", counted(min, "character")));
                }
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_f64) {
                if length > max {
                    issues.push(format!("Must be at most {}", counted(max, "character")));
                }
            }
            let mut value = string_value.to_string();
            if schema.get("format").and_then(Value::as_str) == Some("uri") {
                match crate::utils::zod::safe_parse(
                    &crate::utils::zod::string().url(),
                    &Value::String(value.clone()),
                ) {
                    Ok(Value::String(href)) => value = href,
                    _ => issues.push("Must be a valid URI, e.g. https://example.com".to_string()),
                }
            } else if let Some(error) = validate_string_format(string_value, schema) {
                issues.push(error.to_string());
            }
            if !issues.is_empty() {
                return ValidationResult::invalid(issues.join("; "));
            }
            ValidationResult::valid(Value::String(value))
        }
        Some("number") | Some("integer") => {
            let is_integer_schema = schema_type(schema) == Some("integer");
            let range_msg = number_range_message(schema, is_integer_schema);
            // CC `:200-216`, zod v4: `z.coerce.number()` is `Number(value)`
            // and then rejects NaN and the infinities; `.int()` takes a safe
            // integer only. A fraction ends the checks there; an integer past
            // the safe range goes on to `.min` / `.max`, each of which adds
            // the same message again.
            let parsed = crate::utils::string_utils::js_string_to_number(string_value);
            if !parsed.is_finite() || is_integer_schema && parsed.fract() != 0.0 {
                return ValidationResult::invalid(range_msg);
            }
            let failed = [
                is_integer_schema && parsed.abs() > 9_007_199_254_740_991.0,
                schema
                    .get("minimum")
                    .and_then(Value::as_f64)
                    .is_some_and(|min| parsed < min),
                schema
                    .get("maximum")
                    .and_then(Value::as_f64)
                    .is_some_and(|max| parsed > max),
            ]
            .into_iter()
            .filter(|failed| *failed)
            .count();
            if failed > 0 {
                return ValidationResult::invalid(vec![range_msg; failed].join("; "));
            }
            ValidationResult::valid(crate::utils::zod::js_number_to_json(parsed))
        }
        Some("boolean") => {
            // Mirrors z.coerce.boolean(): JavaScript Boolean(stringValue).
            ValidationResult::valid(Value::Bool(!string_value.is_empty()))
        }
        _ => ValidationResult::invalid(format!("Unsupported schema: {schema}")),
    }
}

fn string_format(schema: &Value) -> Option<&str> {
    (schema_type(schema) == Some("string"))
        .then(|| schema.get("format").and_then(Value::as_str))
        .flatten()
}

/// Maps to: CC `getFormatHint(...)`.
pub fn get_format_hint(schema: &Value) -> Option<String> {
    match schema_type(schema) {
        Some("string") => match string_format(schema)? {
            "email" => Some("email address, e.g. user@example.com".to_string()),
            "uri" => Some("URI, e.g. https://example.com".to_string()),
            "date" => Some("date, e.g. 2024-03-15".to_string()),
            "date-time" => Some("date-time, e.g. 2024-03-15T14:30:00Z".to_string()),
            _ => Some("undefined, e.g. undefined".to_string()),
        },
        Some("number") | Some("integer") => {
            let is_integer_schema = schema_type(schema) == Some("integer");
            let minimum = schema.get("minimum").and_then(Value::as_f64);
            let maximum = schema.get("maximum").and_then(Value::as_f64);
            match (minimum, maximum) {
                (Some(min), Some(max)) => Some(format!(
                    "({} between {} and {})",
                    schema_type(schema)?,
                    format_num(min, is_integer_schema),
                    format_num(max, is_integer_schema)
                )),
                (Some(min), None) => Some(format!(
                    "({} >= {})",
                    schema_type(schema)?,
                    format_num(min, is_integer_schema)
                )),
                (None, Some(max)) => Some(format!(
                    "({} <= {})",
                    schema_type(schema)?,
                    format_num(max, is_integer_schema)
                )),
                (None, None) => Some(format!(
                    "({}, e.g. {})",
                    schema_type(schema)?,
                    if is_integer_schema { "42" } else { "3.14" }
                )),
            }
        }
        _ => None,
    }
}

/// Maps to: CC `isDateTimeSchema(...)`.
pub fn is_date_time_schema(schema: &Value) -> bool {
    schema_type(schema) == Some("string")
        && matches!(string_format(schema), Some("date" | "date-time"))
}

/// Maps to: CC `:307-336` `validateElicitationInputAsync`: a date that fails
/// and does not look like ISO 8601 is read as natural language by Haiku.
pub async fn validate_elicitation_input_async(
    string_value: &str,
    schema: &Value,
    signal: &crate::tool::AbortController,
) -> ValidationResult {
    let sync_result = validate_elicitation_input(string_value, schema);
    if sync_result.is_valid {
        return sync_result;
    }

    if is_date_time_schema(schema) && !looks_like_iso8601(string_value) {
        let format = if string_format(schema) == Some("date") {
            DateTimeFormat::Date
        } else {
            DateTimeFormat::DateTime
        };
        if let Ok(value) = parse_natural_language_date_time(string_value, format, signal).await {
            let validated_parsed = validate_elicitation_input(&value, schema);
            if validated_parsed.is_valid {
                return validated_parsed;
            }
        }
    }

    sync_result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC's zod v4 string chain for format `uri` (`:143-181`), as Node 24 and
    /// Bun run it: `new URL` decides, the value becomes the `href`, lengths
    /// are UTF-16 code units, and every failing check is reported.
    #[test]
    fn validate_elicitation_uri_follows_zod_url() {
        let uri = |min: Option<u64>, max: Option<u64>| {
            let mut schema = serde_json::json!({ "type": "string", "format": "uri" });
            if let Some(min) = min {
                schema["minLength"] = min.into();
            }
            if let Some(max) = max {
                schema["maxLength"] = max.into();
            }
            schema
        };
        let bad = "Must be a valid URI, e.g. https://example.com";
        for (input, min, max, expected) in [
            ("mailto:x@y.z", None, None, Ok("mailto:x@y.z")),
            ("https://[::1", None, None, Err(bad.to_string())),
            ("HTTPS://Example.COM", None, None, Ok("https://example.com")),
            (" https://x.com ", None, None, Ok("https://x.com")),
            (
                "ab",
                Some(5),
                None,
                Err(format!("Must be at least 5 characters; {bad}")),
            ),
            (
                "\u{1F600}\u{1F600}x",
                None,
                Some(4),
                Err(format!("Must be at most 4 characters; {bad}")),
            ),
            ("\u{1F600}\u{1F600}", None, Some(4), Err(bad.to_string())),
            (
                "https://example.com/",
                Some(1),
                Some(3),
                Err("Must be at most 3 characters".to_string()),
            ),
        ] {
            let expected = match expected {
                Ok(value) => ValidationResult::valid(Value::String(value.to_string())),
                Err(error) => ValidationResult::invalid(error),
            };
            assert_eq!(
                validate_elicitation_input(input, &uri(min, max)),
                expected,
                "{input:?}"
            );
        }
    }

    /// zod 4's `email()`, `date()` and `datetime({ offset: true })`, which
    /// CC's form runs on a field's text (`:155-181`): the verdicts Node 24
    /// and Bun give.
    #[test]
    fn string_formats_accept_what_zod_accepts() {
        let cases: [(&str, &[&str], &[&str]); 3] = [
            (
                "email",
                &["a@b.co", "A.B+c@d-e.co", "o'x@b.co"],
                &[
                    "a@b",
                    "a..b@c.co",
                    ".a@b.co",
                    "a.@b.co",
                    "é@b.co",
                    "a@b.c",
                    "a@-b.co",
                    "a@b_c.co",
                    "a@b.co ",
                    "a@@b.co",
                    "a@1.2.3.4",
                ],
            ),
            (
                "date",
                &["2024-03-15", "2024-02-29", "0000-01-01", "2000-02-29"],
                &[
                    "2023-02-29",
                    "2024-02-30",
                    "2024-3-5",
                    "2024-13-01",
                    "10000-01-01",
                    "2024-04-31",
                    "2024-03-15 ",
                    "2100-02-29",
                ],
            ),
            (
                "date-time",
                &[
                    "2024-03-15T14:30:00Z",
                    "2024-03-15T14:30Z",
                    "2024-03-15T14:30:00+08:00",
                    "2024-03-15T14:30:00.123456Z",
                    "2024-03-15T14:30:00+24:00",
                    "2024-03-15T14:30:00+14:60",
                    "2024-03-15T14:30:00-00:00",
                ],
                &[
                    "2024-03-15t14:30:00z",
                    "2024-03-15 14:30:00Z",
                    "2024-03-15T14:30:00",
                    "2024-03-15T14:30:00+0800",
                    "2024-03-15T14:30:00-07",
                    "2024-03-15T24:00:00Z",
                    "2024-03-15T23:59:60Z",
                    "2024-02-30T00:00:00Z",
                    "2024-03-15T14:30:00.Z",
                ],
            ),
        ];
        for (format, valid, invalid) in cases {
            let schema = serde_json::json!({ "type": "string", "format": format });
            for (texts, expected) in [(valid, true), (invalid, false)] {
                for text in texts {
                    assert_eq!(
                        validate_elicitation_input(text, &schema).is_valid,
                        expected,
                        "{format} {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn validate_elicitation_input_matches_official_number_range_messages() {
        let number = serde_json::json!({ "type": "number", "minimum": 1, "maximum": 3 });
        assert_eq!(
            validate_elicitation_input("4", &number),
            ValidationResult::invalid("Must be a number between 1.0 and 3.0")
        );
        assert_eq!(
            validate_elicitation_input("2.5", &number),
            ValidationResult::valid(serde_json::json!(2.5))
        );
        // The content goes back to the server as `JSON.stringify` writes the
        // Number: `2`, not serde's `2.0`.
        let unbounded = serde_json::json!({ "type": "number" });
        for (input, written) in [("2", "2"), ("2.0", "2"), ("-0", "0"), ("1e21", "1e+21")] {
            let ValidationResult { value, .. } = validate_elicitation_input(input, &unbounded);
            assert_eq!(
                serde_json::to_string(&value.unwrap()).unwrap(),
                written,
                "{input:?}"
            );
        }

        let integer = serde_json::json!({ "type": "integer", "minimum": 1, "maximum": 3 });
        assert_eq!(
            validate_elicitation_input("2.5", &integer),
            ValidationResult::invalid("Must be an integer between 1 and 3")
        );
        assert_eq!(
            validate_elicitation_input("2", &integer),
            ValidationResult::valid(serde_json::json!(2))
        );

        // `Number(value)` then zod v4: NaN and the infinities fail, `0x`
        // counts, and `.int()` stops at the safe integers.
        let number = serde_json::json!({ "type": "number" });
        for input in ["nan", "Infinity", "1_0"] {
            assert_eq!(
                validate_elicitation_input(input, &number),
                ValidationResult::invalid("Must be a number"),
                "{input:?}"
            );
        }
        let integer = serde_json::json!({ "type": "integer" });
        assert_eq!(
            validate_elicitation_input("0x10", &integer),
            ValidationResult::valid(serde_json::json!(16))
        );
        assert_eq!(
            validate_elicitation_input("9007199254740992", &integer),
            ValidationResult::invalid("Must be an integer")
        );
    }
}
