//! Maps to: CC `components/CtrlOToExpand.tsx`.

use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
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
    if in_sub_agent || in_virtual_list {
        return element! { View {} }.into_any();
    }

    element! {
        KeyboardShortcutHint(
            shortcut: expand_shortcut,
            action: "expand".to_string(),
            parens: true,
            dim: true,
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `ctrlOToExpand()`: `chalk.dim` around the hint (chalk 5.6.2 at
    /// level 3: `\x1b[2m…\x1b[22m`), plain when colour is off.
    #[test]
    fn string_helper_uses_configured_shortcut_boundary() {
        let previous_level = chalk::stdout_level();
        chalk::set_stdout_level(0);
        let plain = ctrl_o_to_expand();
        chalk::set_stdout_level(3);
        let dimmed = ctrl_o_to_expand();
        chalk::set_stdout_level(previous_level);
        assert_eq!(plain, "(ctrl+o to expand)");
        assert_eq!(dimmed, "\u{1b}[2m(ctrl+o to expand)\u{1b}[22m");
    }

    /// The value form follows the component: the hint outside the suppression
    /// contexts, nothing inside a sub-agent.
    #[test]
    fn value_form_matches_the_component() {
        #[derive(Default, Props)]
        struct ProbeProps {}

        #[component]
        fn Probe(_props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
            let hint = use_ctrl_o_to_expand(&mut hooks);
            element! { Text(content: format!("{hint:?}")) }
        }

        let top_level = element!(Probe).render(Some(60)).to_string();
        assert_eq!(top_level.trim_end(), "Some(\"(ctrl+o to expand)\")");
        let nested = element! {
            SubAgentProvider {
                Probe
            }
        }
        .render(Some(60))
        .to_string();
        assert_eq!(nested.trim_end(), "None");
    }

    #[test]
    fn component_renders_outside_suppression_contexts() {
        let canvas = element!(CtrlOToExpand).render(Some(60));
        assert_eq!(canvas.to_string().trim_end(), "(ctrl+o to expand)");
        assert_eq!(
            canvas.resolved_text_style(0, 0).expect("dim style").weight,
            Weight::Light
        );
    }

    #[test]
    fn sub_agent_provider_suppresses_hint() {
        let text = element! {
            SubAgentProvider {
                CtrlOToExpand
            }
        }
        .render(Some(60))
        .to_string();
        assert!(text.trim().is_empty(), "canvas=\n{text}");
    }

    #[test]
    fn virtual_list_context_suppresses_hint() {
        let text = element! {
            ContextProvider(value: Context::owned(InVirtualListContext)) {
                CtrlOToExpand
            }
        }
        .render(Some(60))
        .to_string();
        assert!(text.trim().is_empty(), "canvas=\n{text}");
    }
}
