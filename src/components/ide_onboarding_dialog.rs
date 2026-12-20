//! Maps to: CC `components/IdeOnboardingDialog.tsx`.
//!
//! Safety boundary: official `markDialogAsShown()` writes
//! `hasIdeOnboardingBeenShown[terminal] = true` while rendering. Cometix keeps
//! the visible onboarding UI and emits a one-shot `on_mark_shown(terminal)`
//! callback for future runtime wiring; it does not write global config.

use crate::components::design_system::dialog::Dialog;
use crate::utils::ide::{
    IDEExtensionInstallationStatus, ide_mention_shortcut, is_jetbrains_ide, to_ide_display_name,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct IdeOnboardingDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub on_mark_shown: HandlerMut<'a, String>,
    pub installation_status: Option<IDEExtensionInstallationStatus>,
    /// Already-known terminal IDE type. Maps to official `getTerminalIdeType()`
    /// fallback without process/env probing from the component.
    pub terminal_ide_type: Option<String>,
    /// Runtime platform string (`darwin`, `linux`, `win32`) used only for the
    /// official mention shortcut copy.
    pub platform: Option<String>,
    /// Already-known terminal name used by `markDialogAsShown`; defaults to
    /// official `unknown` when absent.
    pub terminal: Option<String>,
}

/// Maps to: CC `IdeOnboardingDialog.tsx` IDE metadata derivation.
pub fn ide_onboarding_metadata(
    installation_status: Option<&IDEExtensionInstallationStatus>,
    terminal_ide_type: Option<&str>,
    platform: Option<&str>,
) -> (String, Option<String>, &'static str, &'static str) {
    let ide_type = installation_status
        .and_then(|status| status.ide_type.as_deref())
        .or(terminal_ide_type);
    let ide_name = to_ide_display_name(ide_type);
    let plugin_or_extension = if is_jetbrains_ide(ide_type) {
        "plugin"
    } else {
        "extension"
    };
    // CC `installedVersion ? … : undefined` — JS truthiness, so an empty
    // version gives no subtitle.
    let subtitle = installation_status
        .and_then(|status| status.installed_version.as_deref())
        .filter(|version| !version.is_empty())
        .map(|version| format!("installed {plugin_or_extension} v{version}"));
    (
        ide_name,
        subtitle,
        plugin_or_extension,
        ide_mention_shortcut(platform),
    )
}

/// Maps to: CC `components/IdeOnboardingDialog.tsx` `IdeOnboardingDialog`.
#[component]
pub fn IdeOnboardingDialog<'a>(
    props: &mut IdeOnboardingDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut pending_done = hooks.use_state(|| false);
    let mut marked_shown = hooks.use_state(|| false);

    if !marked_shown.get() {
        marked_shown.set(true);
        (props.on_mark_shown)(
            props
                .terminal
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
        );
    }

    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "confirm:yes",
        crate::keybindings::types::ContextName::Confirmation,
        || true,
        move || {
            pending_done.set(true);
            true
        },
    );

    if pending_done.get() {
        pending_done.set(false);
        (props.on_done)(());
    }

    let (ide_name, subtitle, _plugin_or_extension, mention_shortcut) = ide_onboarding_metadata(
        props.installation_status.as_ref(),
        props.terminal_ide_type.as_deref(),
        props.platform.as_deref(),
    );
    // CC `:47-52`: `<Text color="claude">✻ </Text>` then the welcome text,
    // one flow in Dialog's bold `ide` title.
    let mut star = StyledSegment::new("✻ ");
    star.styles.color = Some(theme.claude);
    let title = vec![
        star,
        StyledSegment::new(format!("Welcome to Claude Code for {ide_name}")),
    ];

    element! {
        Fragment {
            Dialog(
                title_segments: Some(title),
                subtitle: subtitle,
                color: Some(theme.ide),
                hide_input_guide: true,
                on_cancel: move |_| pending_done.set(true),
            ) {
                View(flex_direction: FlexDirection::Column, gap: 1u32) {
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "• Claude has context of ".to_string(), wrap: TextWrap::NoWrap)
                        Text(content: "⧉ open files".to_string(), color: theme.suggestion, wrap: TextWrap::NoWrap)
                        Text(content: " and ".to_string(), wrap: TextWrap::NoWrap)
                        Text(content: "⧉ selected lines".to_string(), color: theme.suggestion, wrap: TextWrap::NoWrap)
                    }
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "• Review Claude Code's changes ".to_string(), wrap: TextWrap::NoWrap)
                        Text(content: "+11".to_string(), color: theme.diff_added_word, wrap: TextWrap::NoWrap)
                        Text(content: " ".to_string(), wrap: TextWrap::NoWrap)
                        Text(content: "-22".to_string(), color: theme.diff_removed_word, wrap: TextWrap::NoWrap)
                        Text(content: " in the comfort of your IDE".to_string(), wrap: TextWrap::NoWrap)
                    }
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "• Cmd+Esc".to_string(), wrap: TextWrap::NoWrap)
                        Text(content: " for Quick Launch".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: format!("• {mention_shortcut}"), wrap: TextWrap::NoWrap)
                        Text(content: " to reference files or lines in your input".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }
                }
            }
            View(padding_left: 1u32, padding_right: 1u32) {
                Text(
                    content: "Press Enter to continue".to_string(),
                    color: theme.inactive,
                    italic: true,
                    wrap: TextWrap::NoWrap,
                )
            }
        }
    }
}
