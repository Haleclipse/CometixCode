//! Maps to: CC `components/ManagedSettingsSecurityDialog/ManagedSettingsSecurityDialog.tsx`.
//!
//! The official component asks the user to approve organization-managed
//! settings that can execute code or intercept traffic. Cometix preserves the
//! component boundary, copy, dangerous-setting list, and accept/reject callback
//! semantics; it does not exit the process from this UI boundary.

pub mod utils;

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::permissions::permission_dialog::PermissionDialog;
use crate::utils::settings::SettingsJson;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use utils::{extract_dangerous_settings, format_dangerous_settings_list};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagedSettingsSecurityChoice {
    Accept,
    Exit,
}

impl ManagedSettingsSecurityChoice {
    fn value(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Exit => "exit",
        }
    }
}

fn choice_from_value(value: &str) -> ManagedSettingsSecurityChoice {
    match value {
        "accept" => ManagedSettingsSecurityChoice::Accept,
        _ => ManagedSettingsSecurityChoice::Exit,
    }
}

/// Maps to: CC `ManagedSettingsSecurityDialog.tsx` `Select` options.
pub fn managed_settings_security_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Yes, I trust these settings".to_string(),
            value: ManagedSettingsSecurityChoice::Accept.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "No, exit Claude Code".to_string(),
            value: ManagedSettingsSecurityChoice::Exit.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

#[derive(Default, Props)]
pub struct ManagedSettingsSecurityDialogProps<'a> {
    pub settings: SettingsJson,
    pub focused_index: usize,
    pub exit_pending: bool,
    pub exit_key_name: Option<String>,
    pub on_accept: HandlerMut<'a, ()>,
    pub on_reject: HandlerMut<'a, ()>,
}

/// Maps to: CC `ManagedSettingsSecurityDialog.tsx#ManagedSettingsSecurityDialog`.
#[component]
pub fn ManagedSettingsSecurityDialog<'a>(
    props: &mut ManagedSettingsSecurityDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let dangerous = extract_dangerous_settings(Some(&props.settings));
    let settings_list = format_dangerous_settings_list(&dangerous);
    let options = managed_settings_security_options();
    let option_count = options.len().max(1);
    let focused_index = hooks.use_state(|| props.focused_index.min(option_count - 1));
    let mut pending_choice = hooks.use_state(|| Option::<ManagedSettingsSecurityChoice>::None);

    hooks.use_terminal_events({
        let mut focused_index = focused_index;
        let mut pending_choice = pending_choice;
        let options = options.clone();
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match code {
                KeyCode::Up | KeyCode::Char('k') => {
                    focused_index.set(focused_index.get().saturating_sub(1));
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                    focused_index
                        .set((focused_index.get() + 1).min(options.len().saturating_sub(1)));
                }
                KeyCode::Enter => {
                    if let Some(option) = options.get(focused_index.get()) {
                        pending_choice.set(Some(choice_from_value(&option.value)));
                    }
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    pending_choice.set(Some(ManagedSettingsSecurityChoice::Exit));
                }
                _ => {}
            }
        }
    });

    let pending = { pending_choice.read().clone() };
    if let Some(choice) = pending {
        pending_choice.set(None);
        match choice {
            ManagedSettingsSecurityChoice::Accept => (props.on_accept)(()),
            ManagedSettingsSecurityChoice::Exit => (props.on_reject)(()),
        }
    }

    let footer = if props.exit_pending {
        format!(
            "Press {} again to exit",
            props
                .exit_key_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or("Ctrl-C")
        )
    } else {
        "Enter to confirm · Esc to exit".to_string()
    };

    element! {
        PermissionDialog(
            color: Some(theme.warning),
            title_color: Some(theme.warning),
            title: "Managed settings require approval".to_string(),
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_top: 1u32) {
                // CC `:46-50`, `:64-67`: JSX folds the source line breaks
                // into spaces, so each paragraph is one line that wraps.
                Text(
                    content: "Your organization has configured managed settings that could allow execution of arbitrary code or interception of your prompts and responses.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                // CC `:52-62`: default-`wrap` Texts; each item is one
                // `<Text>` flow with the dimmed `· ` nested inside it.
                View(flex_direction: FlexDirection::Column) {
                    Text(content: "Settings requiring approval:".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                    #(settings_list.into_iter().map(|item| element! {
                        View(padding_left: 2u32, flex_direction: FlexDirection::Row) {
                            Text(
                                segments: Some({
                                    let mut bullet = StyledSegment::new("· ");
                                    bullet.styles.color = Some(theme.inactive);
                                    vec![bullet, StyledSegment::new(item)]
                                }),
                                wrap: TextWrap::Wrap,
                            )
                        }
                    }))
                }
                Text(
                    content: "Only accept if you trust your organization's IT administration and expect these settings to be configured.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Select(
                    options: options,
                    focused_index: focused_index.get().min(option_count - 1),
                    visible_option_count: option_count,
                    layout: SelectLayout::CompactVertical,
                    hide_indexes: true,
                )
                // CC `:78-84`: `<Text dimColor>`, default `wrap`.
                Text(content: footer, color: theme.inactive, wrap: TextWrap::Wrap)
            }
        }
    }
}
