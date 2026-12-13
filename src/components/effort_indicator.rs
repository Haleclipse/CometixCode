//! Maps to: CC `components/EffortIndicator.ts`.

use crate::constants::figures::{EFFORT_HIGH, EFFORT_LOW, EFFORT_MAX, EFFORT_MEDIUM, EFFORT_XHIGH};
use crate::utils::effort::{EffortValue, get_displayed_effort_level, model_supports_effort};

/// Maps to: CC `components/EffortIndicator.ts#effortLevelToSymbol`.
pub fn effort_level_to_symbol(level: &str) -> &'static str {
    match level {
        "low" => EFFORT_LOW,
        "medium" => EFFORT_MEDIUM,
        "high" => EFFORT_HIGH,
        "xhigh" => EFFORT_XHIGH,
        "max" => EFFORT_MAX,
        // Defensive parity: remote config can supply unknown values; CC falls
        // back to the high-effort symbol rather than rendering undefined.
        _ => EFFORT_HIGH,
    }
}

/// Maps to: CC `components/EffortIndicator.ts#getEffortNotificationText`.
pub fn get_effort_notification_text(
    effort_value: Option<&EffortValue>,
    model: &str,
) -> Option<String> {
    if !model_supports_effort(model) {
        return None;
    }
    let level = get_displayed_effort_level(model, effort_value);
    Some(format!(
        "{} {level} · /effort",
        effort_level_to_symbol(level)
    ))
}
