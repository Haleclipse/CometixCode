//! Maps to: CC `components/IdeOnboardingDialog.tsx`.

use crate::components::design_system::dialog::Dialog;
use crate::utils::env::Platform;
use crate::utils::ide::{
    IDEExtensionInstallationStatus, get_terminal_ide_type, is_jetbrains_ide, to_ide_display_name,
};
use crate::utils::process_env::JsTruthy as _;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct IdeOnboardingDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub installation_status: Option<IDEExtensionInstallationStatus>,
}

/// Maps to: CC `IdeOnboardingDialog` (`:20-88`): the welcome in an editor's
/// terminal, once for each kind of terminal.
#[component]
pub fn IdeOnboardingDialog<'a>(
    props: &mut IdeOnboardingDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    hooks.use_const(mark_dialog_as_shown);
    let mut pending_done = hooks.use_state(|| false);

    // CC `:27-33` `useKeybindings({ 'confirm:yes', 'confirm:no' })`; the
    // Dialog's own `confirm:no` calls the same `onDone`.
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

    let installation_status = props.installation_status.as_ref();
    let ide_type = installation_status
        .and_then(|status| status.ide_type.clone())
        .or_else(get_terminal_ide_type);
    let ide_name = to_ide_display_name(ide_type.as_deref());
    let plugin_or_extension = if is_jetbrains_ide(ide_type.as_deref()) {
        "plugin"
    } else {
        "extension"
    };
    let subtitle = installation_status
        .and_then(|status| status.installed_version.as_deref())
        .truthy()
        .map(|version| format!("installed {plugin_or_extension} v{version}"));
    let mention_shortcut = if crate::utils::env::get().platform == Platform::MacOS {
        "Cmd+Option+K"
    } else {
        "Ctrl+Alt+K"
    };

    // Each `<Text>` is one flow, its colored spans nested inside it.
    let tinted = |text: &str, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    let title = vec![
        tinted("✻ ", theme.claude),
        StyledSegment::new(format!("Welcome to Claude Code for {ide_name}")),
    ];
    let bullets = [
        vec![
            StyledSegment::new("• Claude has context of "),
            tinted("⧉ open files", theme.suggestion),
            StyledSegment::new(" and "),
            tinted("⧉ selected lines", theme.suggestion),
        ],
        vec![
            StyledSegment::new("• Review Claude Code's changes "),
            tinted("+11", theme.diff_added_word),
            StyledSegment::new(" "),
            tinted("-22", theme.diff_removed_word),
            StyledSegment::new(" in the comfort of your IDE"),
        ],
        vec![
            StyledSegment::new("• Cmd+Esc"),
            tinted(" for Quick Launch", theme.inactive),
        ],
        vec![
            StyledSegment::new(format!("• {mention_shortcut}")),
            tinted(" to reference files or lines in your input", theme.inactive),
        ],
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
                    #(bullets.into_iter().map(|bullet| element! {
                        Text(segments: Some(bullet), wrap: TextWrap::Wrap)
                    }))
                }
            }
            View(padding_left: 1u32, padding_right: 1u32) {
                Text(
                    content: "Press Enter to continue".to_string(),
                    color: theme.inactive,
                    italic: true,
                    wrap: TextWrap::Wrap,
                )
            }
        }
    }
}

/// `envDynamic.terminal || 'unknown'`.
fn shown_for() -> &'static str {
    crate::utils::env_dynamic::terminal()
        .truthy()
        .unwrap_or("unknown")
}

/// Maps to: CC `hasIdeOnboardingDialogBeenShown` (`:90-94`).
pub fn has_ide_onboarding_dialog_been_shown() -> bool {
    crate::utils::config::load_global_config()
        .has_ide_onboarding_been_shown
        .is_some_and(|shown| shown.get(shown_for()) == Some(&true))
}

/// Maps to: CC `markDialogAsShown` (`:96-108`).
fn mark_dialog_as_shown() {
    if has_ide_onboarding_dialog_been_shown() {
        return;
    }
    let _ = crate::utils::config::save_global_config(|current| {
        current
            .has_ide_onboarding_been_shown
            .get_or_insert_default()
            .insert(shown_for().to_string(), true);
    });
}
