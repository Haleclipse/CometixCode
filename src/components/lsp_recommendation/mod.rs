//! Maps to: CC `components/LspRecommendation/LspRecommendationMenu.tsx`.
//!
//! LSP plugin recommendation prompt, including the official 30-second
//! automatic `no` response. The menu always renders its Select and CC's
//! `PermissionDialog` listens to nothing, so the menu is the Select's
//! dedicated host and calls `use_select_state` + `use_select_input` itself:
//! `onChange` maps the value, `onCancel` answers `no`.

use crate::components::custom_select::select::SelectOptionLabel;
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::permissions::permission_dialog::PermissionDialog;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;

/// Maps to: CC `LspRecommendationMenu.tsx:13` `AUTO_DISMISS_MS`.
pub const AUTO_DISMISS_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LspRecommendationResponse {
    Yes,
    No,
    Never,
    Disable,
}

impl LspRecommendationResponse {
    pub fn value(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
            Self::Never => "never",
            Self::Disable => "disable",
        }
    }
}

/// Maps to: CC `onSelect(value)`: a value outside the four answers nothing.
fn response_from_value(value: &str) -> Option<LspRecommendationResponse> {
    match value {
        "yes" => Some(LspRecommendationResponse::Yes),
        "no" => Some(LspRecommendationResponse::No),
        "never" => Some(LspRecommendationResponse::Never),
        "disable" => Some(LspRecommendationResponse::Disable),
        _ => None,
    }
}

/// Maps to: CC `LspRecommendationMenu` option construction.
pub fn lsp_recommendation_options(plugin_name: &str) -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: format!("Yes, install {plugin_name}"),
            value: LspRecommendationResponse::Yes.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "No, not now".to_string(),
            value: LspRecommendationResponse::No.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: format!("Never for {plugin_name}"),
            value: LspRecommendationResponse::Never.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Disable all LSP recommendations".to_string(),
            value: LspRecommendationResponse::Disable.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC's two JSX labels, `<Text>Yes, install <Text
/// bold>{pluginName}</Text></Text>` and `<Text>Never for <Text
/// bold>{pluginName}</Text></Text>`.
fn lsp_recommendation_option_labels(plugin_name: &str) -> BTreeMap<String, SelectOptionLabel> {
    let bold_name = || {
        let mut name = StyledSegment::new(plugin_name.to_string());
        name.styles.bold = Some(true);
        name
    };
    BTreeMap::from([
        (
            LspRecommendationResponse::Yes.value().to_string(),
            vec![StyledSegment::new("Yes, install "), bold_name()],
        ),
        (
            LspRecommendationResponse::Never.value().to_string(),
            vec![StyledSegment::new("Never for "), bold_name()],
        ),
    ])
}

#[derive(Default, Props)]
pub struct LspRecommendationMenuProps<'a> {
    pub plugin_name: String,
    pub plugin_description: Option<String>,
    pub file_extension: String,
    pub on_response: HandlerMut<'a, LspRecommendationResponse>,
}

/// Maps to: CC `LspRecommendationMenu(...)`.
#[component]
pub fn LspRecommendationMenu<'a>(
    props: &mut LspRecommendationMenuProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let options = lsp_recommendation_options(&props.plugin_name);
    let mut timed_out = hooks.use_state(|| false);

    // CC `:25-33`: the 30-second auto-dismiss timer, set once on mount and
    // cleared on unmount; it counts as ignored (`no`). An interval stands in
    // for the one-shot timeout: the first answer unmounts the menu.
    hooks.use_interval(
        move || timed_out.set(true),
        Some(std::time::Duration::from_millis(AUTO_DISMISS_MS)),
    );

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
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled();
    let timer_fired = timed_out.get();
    if timer_fired {
        timed_out.set(false);
    }
    // One answer per frame: in CC the first `onResponse` clears the
    // recommendation, which unmounts the menu and clears its timer.
    let response = accepted
        .as_deref()
        .and_then(response_from_value)
        .or(cancelled.then_some(LspRecommendationResponse::No))
        .or(timer_fired.then_some(LspRecommendationResponse::No));
    if let Some(response) = response {
        (props.on_response)(response);
    }
    let navigation = state.navigation.snapshot();

    element! {
        PermissionDialog(title: "LSP Plugin Recommendation".to_string()) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                View(margin_bottom: 1u32) {
                    Text(
                        content: "LSP provides code intelligence like go-to-definition and error checking".to_string(),
                        color: theme.inactive,
                        wrap: TextWrap::Wrap,
                    )
                }
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Plugin:".to_string(), color: theme.inactive)
                    Text(content: format!(" {}", props.plugin_name))
                }
                #(props.plugin_description.as_ref().filter(|s| !s.is_empty()).map(|description| element! {
                    View {
                        Text(content: description.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                }))
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "Triggered by:".to_string(), color: theme.inactive)
                    Text(content: format!(" {} files", props.file_extension))
                }
                View(margin_top: 1u32) {
                    Text(content: "Would you like to install this LSP plugin?".to_string())
                }
                View {
                    Select(
                        options: options,
                        option_labels: lsp_recommendation_option_labels(&props.plugin_name),
                        focused_index: navigation.focused_index().unwrap_or(0),
                        selected_value: state.committed_value(),
                        visible_option_count: navigation.visible_option_count,
                        visible_from_index: navigation.visible_from_index,
                    )
                }
            }
        }
    }
}
