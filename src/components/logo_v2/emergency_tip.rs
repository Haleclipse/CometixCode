//! Maps to: CC `components/LogoV2/EmergencyTip.tsx`.
//!
//! The official component reads a cached GrowthBook config value and records
//! the shown tip in global config. Cometix keeps this component pure for now:
//! callers provide the cached tip and last-shown value, and no config writes or
//! GrowthBook calls occur inside the render boundary.

use iocraft::prelude::*;

pub const EMERGENCY_TIP_CONFIG_NAME: &str = "tengu-top-of-feed-tip";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmergencyTipColor {
    #[default]
    Dim,
    Warning,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TipOfFeed {
    pub tip: String,
    pub color: EmergencyTipColor,
}

#[derive(Default, Props)]
pub struct EmergencyTipProps {
    pub tip: TipOfFeed,
    pub last_shown_tip: Option<String>,
}

#[component]
pub fn EmergencyTip(props: &EmergencyTipProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let tip = tip_of_feed_to_show(&props.tip, props.last_shown_tip.as_deref());

    element! {
        Fragment {
            #(tip.map(|tip| {
                let color = match tip.color {
                    EmergencyTipColor::Dim => theme.inactive,
                    EmergencyTipColor::Warning => theme.warning,
                    EmergencyTipColor::Error => theme.error,
                };
                element! {
                    View(padding_left: 2u32, flex_direction: FlexDirection::Column) {
                        Text(content: tip.tip, color: color, wrap: TextWrap::NoWrap)
                    }
                }
            }))
        }
    }
}

pub fn tip_of_feed_to_show(tip: &TipOfFeed, last_shown_tip: Option<&str>) -> Option<TipOfFeed> {
    if tip.tip.is_empty() {
        return None;
    }
    if last_shown_tip == Some(tip.tip.as_str()) {
        return None;
    }
    Some(tip.clone())
}

/// Maps to: CC `getDynamicConfig_CACHED_MAY_BE_STALE<TipOfFeed>(CONFIG_NAME, DEFAULT_TIP)`
/// for the specific `tengu-top-of-feed-tip` dynamic config.
///
/// This is intentionally a typed LogoV2 helper, not a generic GrowthBook
/// runtime: it only parses an already-present cached value and never refreshes,
/// logs exposure, reads arbitrary experiment keys, or writes config.
pub fn tip_of_feed_from_cached_growthbook_value(value: Option<&serde_json::Value>) -> TipOfFeed {
    let Some(value) = value else {
        return TipOfFeed::default();
    };
    let tip = value
        .get("tip")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string();
    if tip.is_empty() {
        return TipOfFeed::default();
    }
    let color = match value
        .get("color")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("dim")
    {
        "warning" => EmergencyTipColor::Warning,
        "error" => EmergencyTipColor::Error,
        _ => EmergencyTipColor::Dim,
    };
    TipOfFeed { tip, color }
}

/// Maps to: CC `EmergencyTip.tsx` `getTipOfFeed()`.
///
/// Cometix resolves the `tengu-top-of-feed-tip` payload from the
/// source-controlled switch table instead of GrowthBook.
pub fn get_tip_of_feed() -> TipOfFeed {
    let value = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::EmergencyTip,
    )
    .then(|| serde_json::Value::Object(serde_json::Map::new()));
    tip_of_feed_from_cached_growthbook_value(value.as_ref())
}
