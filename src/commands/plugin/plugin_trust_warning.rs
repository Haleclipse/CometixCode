//! Maps to: CC commands/plugin/PluginTrustWarning.tsx.
use iocraft::prelude::*;
/// Maps to: CC PluginTrustWarning.tsx:6-20#PluginTrustWarning.
#[component]
pub fn PluginTrustWarning(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let custom = crate::utils::plugins::marketplace_helpers::get_plugin_trust_message()
        .filter(|s| !s.is_empty())
        .map(|s| format!(" {s}"))
        .unwrap_or_default();
    // PORTING `Ink row box holding wrapping text`: the glyph keeps its two
    // columns, only the message shrinks and wraps.
    element! { View(margin_bottom:1u32) {
        View(flex_shrink:0.0f32){Text(content:format!("{} ",crate::constants::figures::figures().warning),color:theme.claude)}
        // CC `:11` `<Text dimColor italic>`: ThemedText's `inactive` foreground.
        Text(content:format!("Make sure you trust a plugin before installing, updating, or using it. Anthropic does not control what MCP servers, files, or other software are included in plugins and cannot verify that they will work as intended or that they won't change. See each plugin's homepage for more information.{custom}"),color:theme.inactive,italic:true)
    } }
}
