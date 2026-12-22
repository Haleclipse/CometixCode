//! Maps to: CC `utils/mcp/dateTimeParser.ts`.

use crate::services::api::claude::{self, Options, SystemPrompt};
use crate::types::message::AssistantContent;
use crate::utils::string_utils::JsTrim;

/// Maps to: CC `DateTimeParseResult` (`:6-8`): the ISO 8601 text, or the
/// message for the user.
pub type DateTimeParseResult = Result<String, String>;

/// Maps to: CC `:25` `format`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeFormat {
    /// `YYYY-MM-DD`.
    Date,
    /// ISO 8601 with time.
    DateTime,
}

/// Maps to: CC `:39-48`.
const SYSTEM_PROMPT: [&str; 8] = [
    "You are a date/time parser that converts natural language into ISO 8601 format.",
    "You MUST respond with ONLY the ISO 8601 formatted string, with no explanation or additional text.",
    "If the input is ambiguous, prefer future dates over past dates.",
    "For times without dates, use today's date.",
    "For dates without times, do not include a time component.",
    "If the input is incomplete or you cannot confidently parse it into a valid date, respond with exactly \"INVALID\" (nothing else).",
    "Examples of INVALID input: partial dates like \"2025-01-\", lone numbers like \"13\", gibberish.",
    "Examples of valid natural language: \"tomorrow\", \"next Monday\", \"jan 1st 2025\", \"in 2 hours\", \"yesterday\".",
];

/// Maps to: CC `:28-36`, `:51-65`: the question with the current time as its context.
fn user_prompt(
    input: &str,
    format: DateTimeFormat,
    now: chrono::DateTime<chrono::Local>,
) -> String {
    let current_date_time = now
        .to_utc()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let timezone_offset = now.offset().local_minus_utc() / 60;
    let timezone = format!(
        "{}{:02}:{:02}",
        if timezone_offset >= 0 { '+' } else { '-' },
        timezone_offset.abs() / 60,
        timezone_offset.abs() % 60
    );
    let day_of_week = now.format("%A");
    let format_description = match format {
        DateTimeFormat::Date => "YYYY-MM-DD (date only, no time)".to_string(),
        DateTimeFormat::DateTime => {
            format!("YYYY-MM-DDTHH:MM:SS{timezone} (full date-time with timezone)")
        }
    };
    format!(
        "Current context:
- Current date and time: {current_date_time} (UTC)
- Local timezone: {timezone}
- Day of week: {day_of_week}

User input: \"{input}\"

Output format: {format_description}

Parse the user's input into ISO 8601 format. Return ONLY the formatted string, or \"INVALID\" if the input is incomplete or unparseable."
    )
}

/// Maps to: CC `:23-111` `parseNaturalLanguageDateTime`: natural language
/// ("tomorrow at 3pm", "next Monday") into ISO 8601 through Haiku.
pub async fn parse_natural_language_date_time(
    input: &str,
    format: DateTimeFormat,
    signal: &crate::tool::AbortController,
) -> DateTimeParseResult {
    let system_prompt: SystemPrompt = SYSTEM_PROMPT.map(str::to_string).to_vec();
    let user_prompt = user_prompt(input, format, chrono::Local::now());

    let mut options = Options::new(
        crate::utils::model::model::get_small_fast_model(),
        "mcp_datetime_parse".to_string(),
    );
    options.agents = Vec::new();
    options.is_non_interactive_session = false;
    options.has_append_system_prompt = false;
    options.mcp_tools = Vec::new();
    options.enable_prompt_caching = Some(false);
    options.abort_signal = Some(signal.signal());

    let response = match claude::query_haiku(&system_prompt, &user_prompt, None, &options).await {
        Ok(response) => response,
        // CC `queryHaiku` hands back an API error as its reply, which then
        // does not start with a year.
        Err(error) => match error.downcast::<claude::QueryModelApiErrorMessage>() {
            Ok(api_error) => api_error.0.to_assistant_message(),
            Err(error) => {
                // Log error but don't expose details to user
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
                return Err(
                    "Unable to parse date/time. Please enter in ISO 8601 format manually."
                        .to_string(),
                );
            }
        },
    };
    let text = response
        .content
        .into_iter()
        .filter_map(|content| match content {
            AssistantContent::Text(text) => Some(text.text),
            _ => None,
        })
        .collect::<String>();
    let parsed_text = text.js_trim();

    // Validate that we got something usable; it should start with a year.
    // `/^\d{4}/` takes the empty answer and "INVALID" with it.
    let starts_with_year = parsed_text
        .as_bytes()
        .get(..4)
        .is_some_and(|year| year.iter().all(u8::is_ascii_digit));
    if !starts_with_year {
        return Err("Unable to parse date/time from input".to_string());
    }
    Ok(parsed_text.to_string())
}

/// Maps to: CC `:117-121` `looksLikeISO8601`,
/// `/^\d{4}-\d{2}-\d{2}(T|$)/` on the trimmed input.
pub fn looks_like_iso8601(input: &str) -> bool {
    static ISO_8601: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}(?:T|$)").expect("ISO 8601 pattern")
    });
    ISO_8601.is_match(input.js_trim())
}
