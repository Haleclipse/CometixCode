//! Maps to: CC `components/CtrlOToExpand.tsx`.

use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use iocraft::components::InVirtualListContext;
use iocraft::prelude::*;

/// Maps to CC's private `SubAgentContext`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubAgentContext;

#[derive(Default, Props)]
pub struct SubAgentProviderProps {
    pub children: Vec<AnyElement<'static>>,
}

/// Suppresses nested expand hints in sub-agent output.
#[component]
pub fn SubAgentProvider(props: &mut SubAgentProviderProps) -> impl Into<AnyElement<'static>> {
    let children = props.children.drain(..).collect::<Vec<_>>();
    element! {
        ContextProvider(value: Context::owned(SubAgentContext)) {
            #(children)
        }
    }
}

/// What CC's `CtrlOToExpand` (`CtrlOToExpand.tsx:24-40`) renders, as text:
/// `None` in a sub-agent or virtual list subtree, otherwise
/// `(<shortcut> to expand)`. The shortcut is read before that check, as CC's
/// hook is. Port-only value form of the component, for the two places an
/// element cannot go: a component that lays the hint out inside its own text
/// (Ink nests `<CtrlOToExpand />` in a `<Text>`, so it wraps with the
/// sentence), and the drawing component that hands the hint to the plain-fn
/// tool row renderers.
pub fn use_ctrl_o_to_expand(hooks: &mut Hooks) -> Option<String> {
    let in_sub_agent = hooks.try_use_context::<SubAgentContext>().is_some();
    let in_virtual_list = hooks.try_use_context::<InVirtualListContext>().is_some();
    let expand_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        hooks,
        "app:toggleTranscript",
        crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    (!in_sub_agent && !in_virtual_list).then(|| format!("({expand_shortcut} to expand)"))
}

/// Maps to CC `CtrlOToExpand` (`CtrlOToExpand.tsx:24-40`):
/// `<Text dimColor><KeyboardShortcutHint shortcut action="expand" parens /></Text>`,
/// nothing in a sub-agent or virtual list subtree. The shortcut is read before
/// the early return, as CC's hook is.
#[component]
pub fn CtrlOToExpand(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let in_sub_agent = hooks.try_use_context::<SubAgentContext>().is_some();
    let in_virtual_list = hooks.try_use_context::<InVirtualListContext>().is_some();
    let expand_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "app:toggleTranscript",
        crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    let inactive = hooks.use_context::<crate::utils::theme::Theme>().inactive;
    let inherited = hooks
        .try_use_context::<KeyboardShortcutHintStyleContext>()
        .map(|context| *context)
        .unwrap_or_default();
    if in_sub_agent || in_virtual_list {
        return element! { View {} }.into_any();
    }

    // CC `:35-37` `<Text dimColor><KeyboardShortcutHint …/></Text>`: the
    // hint's uncolored text takes the theme's `inactive`, not SGR dim. A
    // parent's italic still reaches it; a parent's `dimColor` is only a color,
    // which this one replaces, so an inherited SGR `dim` stand-in is dropped.
    element! {
        ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
            color: Some(inactive),
            dim: false,
            ..inherited
        })) {
            KeyboardShortcutHint(
                shortcut: expand_shortcut,
                action: "expand".to_string(),
                parens: true,
            )
        }
    }
    .into_any()
}

/// Maps to CC `ctrlOToExpand()` (`CtrlOToExpand.tsx:42-48`), the hint in a
/// string — `renderTruncatedContent`'s, for Bash and MCP output. It reads
/// `getShortcutDisplay` and is `chalk.dim`, and no sub-agent check applies.
pub fn ctrl_o_to_expand() -> String {
    let shortcut = crate::keybindings::shortcut_format::get_shortcut_display(
        "app:toggleTranscript",
        &crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    chalk::Chalk::new()
        .dim()
        .apply(&format!("({shortcut} to expand)"))
}
