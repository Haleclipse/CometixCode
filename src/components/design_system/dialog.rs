//! Maps to: CC `components/design-system/Dialog.tsx`.
//! Dialog shell built on Pane. When rendered inside FullscreenLayout's modal
//! context, Pane suppresses its own divider just like the official Ink tree.

use super::byline::Byline;
use super::keyboard_shortcut_hint::{KeyboardShortcutHint, KeyboardShortcutHintStyleContext};
use super::pane::Pane;
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::{
    ExitState, use_exit_on_ctrl_cd_with_keybindings,
};
use iocraft::prelude::*;

/// Maps to: CC `design-system/Dialog.tsx:22-23` `inputGuide` function prop.
/// L1 React callback/children carrier: the caller owns the ExitState decision
/// and returns the corresponding iocraft element instead of a React node.
pub type DialogInputGuide = std::sync::Arc<dyn Fn(ExitState) -> AnyElement<'static> + Send + Sync>;

#[derive(Default, Props)]
pub struct DialogProps<'a> {
    pub title: String,
    /// Maps to official `title: React.ReactNode` when it is a flow of styled
    /// runs (PORTING.md L1 `Explicit structured Ink text-flow carrier`). The
    /// runs sit inside Dialog's own `<Text bold color={color}>`
    /// (`Dialog.tsx:78-80`), so they are bold and take the dialog colour
    /// unless a run sets its own. When present it replaces `title`.
    pub title_segments: Option<Vec<StyledSegment>>,
    pub subtitle: Option<String>,
    /// The same for `subtitle: React.ReactNode`, inside `<Text dimColor>`
    /// (`:81`). When present it replaces `subtitle`.
    pub subtitle_segments: Option<Vec<StyledSegment>>,
    pub color: Option<Color>,
    pub hide_input_guide: bool,
    pub hide_border: bool,
    /// Maps to official `isCancelActive`; defaults to true when omitted.
    pub is_cancel_active: Option<bool>,
    /// Rust-side text equivalent of official `inputGuide(exitState)`.
    pub input_guide: Option<String>,
    /// Maps to: CC `Dialog.tsx:88` `inputGuide(exitState)`. A supplied function
    /// decides its own pending-state priority, just as the source caller does.
    pub input_guide_renderer: Option<DialogInputGuide>,
    /// Rich iocraft equivalent of an official custom `inputGuide` tree. The
    /// pending Ctrl-C/D hint still takes precedence.
    pub input_guide_children: Vec<AnyElement<'static>>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn Dialog<'a>(props: &mut DialogProps<'a>, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let mut should_cancel = hooks.use_state(|| false);
    let is_cancel_active = props.is_cancel_active.unwrap_or(true);
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, is_cancel_active);

    // Maps to: CC `design-system/Dialog.tsx:55` —
    // `useKeybinding('confirm:no', ...)`. `escape` and `n` both resolve to
    // confirm:no via the Confirmation context table; Confirmation's escape
    // binding out-ranks Chat's chat:cancel (last-wins), and this deeper
    // component consumes the event before Repl's cancel handler bubbles.
    let keybinding_runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        keybinding_runtime,
        "confirm:no",
        crate::keybindings::types::ContextName::Confirmation,
        move || is_cancel_active,
        move || {
            let mut should_cancel = should_cancel;
            should_cancel.set(true);
            true
        },
    );

    if should_cancel.get() {
        should_cancel.set(false);
        (props.on_cancel)(());
    }

    // Official Dialog defaults both title and Pane to the `permission` theme
    // color rather than leaving an omitted color at terminal foreground.
    let color = props.color.or_else(|| {
        hooks
            .try_use_context::<crate::utils::theme::Theme>()
            .map(|theme| theme.permission)
            .or_else(|| Some(crate::utils::theme::current().permission))
    });
    let title = props.title.clone();
    let title_segments = props.title_segments.clone();
    // CC `:81` `{subtitle && <Text dimColor>{subtitle}</Text>}`: an empty
    // string draws nothing; `dimColor` is ThemedText's inactive foreground.
    let subtitle_segments = props.subtitle_segments.clone().or_else(|| {
        props
            .subtitle
            .clone()
            .filter(|subtitle| !subtitle.is_empty())
            .map(|subtitle| vec![StyledSegment::new(subtitle)])
    });
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let hide_input_guide = props.hide_input_guide;
    let input_guide = props.input_guide.clone();
    let input_guide_children = props.input_guide_children.drain(..).collect::<Vec<_>>();
    let exit_hint = exit_state.hint().map(str::to_string);
    let body = props.children.drain(..).collect::<Vec<_>>();
    let input_guide_element: Option<AnyElement<'static>> = if hide_input_guide {
        None
    } else if let Some(render_input_guide) = props.input_guide_renderer.as_ref() {
        let input_guide = render_input_guide(exit_state);
        Some(
            element! {
                View(margin_top: 1u32) {
                    ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                        dim: true,
                        italic: true,
                        color: None,
                    })) {
                        #(input_guide)
                    }
                }
            }
            .into_any(),
        )
    } else if let Some(exit_hint) = exit_hint {
        // Retain the existing text/children carrier behavior for callers that
        // have not supplied the source-shaped inputGuide callback.
        Some(
            element! {
                View(margin_top: 1u32) {
                    Text(
                        content: exit_hint,
                        dim: true,
                        italic: true,
                    )
                }
            }
            .into_any(),
        )
    } else if !input_guide_children.is_empty() {
        Some(
            element! {
                View(margin_top: 1u32) {
                    ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                        dim: true,
                        italic: true,
                        color: None,
                    })) {
                        #(input_guide_children)
                    }
                }
            }
            .into_any(),
        )
    } else if let Some(input_guide) = input_guide {
        Some(
            element! {
                View(margin_top: 1u32) {
                    Text(
                        content: input_guide,
                        dim: true,
                        italic: true,
                    )
                }
            }
            .into_any(),
        )
    } else {
        Some(
            element! {
                View(margin_top: 1u32) {
                    ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                        dim: true,
                        italic: true,
                        color: None,
                    })) {
                        Byline {
                            KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "confirm".to_string())
                            ConfigurableShortcutHint(
                                action: "confirm:no".to_string(),
                                context: "Confirmation".to_string(),
                                fallback: "Esc".to_string(),
                                description: "cancel".to_string(),
                            )
                        }
                    }
                }
            }
            .into_any(),
        )
    };

    let content = element! {
        Fragment {
            View(flex_direction: FlexDirection::Column) {
                // CC `Dialog.tsx:76-82`: the title and subtitle are plain
                // `<Text>`s, which wrap.
                Text(content: title, segments: title_segments, color: color, weight: Weight::Bold)
                #(subtitle_segments.map(|segments| element! {
                    Text(segments: Some(segments), color: inactive)
                }))
            }
            View(margin_top: 1u32, flex_direction: FlexDirection::Column, gap: 1) {
                #(body)
            }
            #(input_guide_element)
        }
    }
    .into_any();

    let rendered: AnyElement<'static> = if props.hide_border {
        element! {
            View(flex_direction: FlexDirection::Column) {
                #(vec![content])
            }
        }
        .into_any()
    } else {
        element! {
            Pane(color: color) {
                #(vec![content])
            }
        }
        .into_any()
    };

    rendered
}
