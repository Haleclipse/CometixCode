//! Maps to: CC `components/mcp/CapabilitiesSection.tsx`.

use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct CapabilitiesSectionProps {
    pub server_tools_count: usize,
    pub server_prompts_count: usize,
    pub server_resources_count: usize,
}

pub fn capability_labels(tools: usize, prompts: usize, resources: usize) -> Vec<&'static str> {
    let mut capabilities = Vec::new();
    if tools > 0 {
        capabilities.push("tools");
    }
    if resources > 0 {
        capabilities.push("resources");
    }
    if prompts > 0 {
        capabilities.push("prompts");
    }
    capabilities
}

#[component]
pub fn CapabilitiesSection(
    props: &CapabilitiesSectionProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| *theme)
        .unwrap_or_else(|| *crate::utils::theme::current());
    let capabilities = capability_labels(
        props.server_tools_count,
        props.server_prompts_count,
        props.server_resources_count,
    );

    // CC `:30-32`: one text, the byline's middots nested in it.
    let mut segments = Vec::new();
    for capability in capabilities {
        if !segments.is_empty() {
            let mut separator = StyledSegment::new(" · ");
            separator.styles.color = Some(theme.inactive);
            segments.push(separator);
        }
        segments.push(StyledSegment::new(capability));
    }
    if segments.is_empty() {
        segments.push(StyledSegment::new("none"));
    }

    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(content: "Capabilities: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
            Text(segments: Some(segments), color: theme.text, wrap: TextWrap::Wrap)
        }
    }
}
