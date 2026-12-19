//! Maps to: CC `components/Passes/Passes.tsx`.
//!
//! Guest passes dialog rendering. Official code fetches OAuth-backed referral
//! eligibility/redemptions and copies the referral link with OSC clipboard. In
//! this safe UI slice those network/clipboard side effects are represented by
//! an explicit `PassesViewState` snapshot and `on_copy_link` callback.

use crate::components::design_system::pane::Pane;
use crate::constants::figures::TEARDROP_ASTERISK;
use crate::services::api::referral::{ReferrerRewardInfo, format_credit_amount};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

pub const V1_TERMS_URL: &str =
    "https://support.claude.com/en/articles/13456702-claude-code-guest-passes";
pub const DEFAULT_TERMS_URL: &str =
    "https://support.claude.com/en/articles/12875061-claude-code-guest-passes";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassStatus {
    pub pass_number: usize,
    pub is_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PassesViewState {
    Loading,
    Unavailable,
    Available {
        pass_statuses: Vec<PassStatus>,
        referral_link: Option<String>,
        referrer_reward: Option<ReferrerRewardInfo>,
    },
}

impl Default for PassesViewState {
    fn default() -> Self {
        Self::Loading
    }
}

/// Maps to: CC `Passes.tsx` sorted passes calculation.
pub fn sorted_passes(pass_statuses: &[PassStatus]) -> Vec<PassStatus> {
    let mut passes = pass_statuses.to_vec();
    passes.sort_by_key(|pass| !pass.is_available);
    passes
}

/// Maps to: CC `Passes.tsx` `availableCount` calculation.
pub fn available_pass_count(pass_statuses: &[PassStatus]) -> usize {
    pass_statuses
        .iter()
        .filter(|pass| pass.is_available)
        .count()
}

#[derive(Default, Props)]
pub struct PassesProps<'a> {
    pub state: PassesViewState,
    pub exit_pending: bool,
    pub exit_key_name: Option<String>,
    pub on_done: HandlerMut<'a, String>,
    pub on_copy_link: HandlerMut<'a, String>,
}

/// Maps to: CC `Passes(...)` render branches.
#[component]
pub fn Passes<'a>(props: &mut PassesProps<'a>, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut pending_copy = hooks.use_state(|| Option::<String>::None);
    let referral_link_for_events = match &props.state {
        PassesViewState::Available { referral_link, .. } => referral_link.clone(),
        _ => None,
    };

    hooks.use_terminal_events({
        let mut pending_copy = pending_copy;
        let referral_link_for_events = referral_link_for_events.clone();
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match code {
                KeyCode::Enter => {
                    if let Some(link) = referral_link_for_events.clone() {
                        pending_copy.set(Some(link));
                    }
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    // Official calls onDone("Guest passes dialog dismissed", { display: 'system' }).
                    pending_copy.set(Some(String::new()));
                }
                _ => {}
            }
        }
    });

    let pending = { pending_copy.read().clone() };
    if let Some(link_or_cancel) = pending {
        pending_copy.set(None);
        if link_or_cancel.is_empty() {
            (props.on_done)("Guest passes dialog dismissed".to_string());
        } else {
            (props.on_copy_link)(link_or_cancel);
        }
    }

    let footer = if props.exit_pending {
        format!(
            "Press {} again to exit",
            props.exit_key_name.as_deref().unwrap_or("Ctrl-C")
        )
    } else {
        match props.state {
            PassesViewState::Available {
                ref referral_link, ..
            } if referral_link.is_some() => "Enter to copy link · Esc to cancel".to_string(),
            _ => "Esc to cancel".to_string(),
        }
    };

    match &props.state {
        PassesViewState::Loading => element! {
            Pane {
                View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                    Text(content: "Loading guest pass information…".to_string(), color: theme.inactive)
                    Text(content: footer, color: theme.inactive, italic: true)
                }
            }
        }
        .into_any(),
        PassesViewState::Unavailable => element! {
            Pane {
                View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                    Text(content: "Guest passes are not currently available.".to_string())
                    Text(content: footer, color: theme.inactive, italic: true)
                }
            }
        }
        .into_any(),
        PassesViewState::Available {
            pass_statuses,
            referral_link,
            referrer_reward,
        } => {
            let available_count = available_pass_count(pass_statuses);
            let sorted = sorted_passes(pass_statuses);
            let terms_url = if referrer_reward.is_some() {
                V1_TERMS_URL
            } else {
                DEFAULT_TERMS_URL
            };
            let share_text = if let Some(reward) = referrer_reward {
                format!(
                    "Share a free week of Claude Code with friends. If they love it and subscribe, you'll get {} of extra usage to keep building.",
                    format_credit_amount(reward)
                )
            } else {
                "Share a free week of Claude Code with friends.".to_string()
            };
            let theme_value = *theme;

            element! {
                Pane {
                    View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                        Text(content: format!("Guest passes · {available_count} left"), color: theme.permission)
                        View(flex_direction: FlexDirection::Row, margin_left: 2u32) {
                            #(sorted.into_iter().take(3).map(|pass| render_ticket(pass, theme_value)))
                        }
                        #(referral_link.as_ref().map(|link| element! {
                            View(margin_left: 2u32) {
                                Text(content: link.clone())
                            }
                        }))
                        // CC `Passes.tsx:213-227`: one `<Text dimColor>` holding
                        // the share text and a nested `<Link>`, so "Terms apply."
                        // continues the same flow (PORTING.md `Explicit structured
                        // Ink text-flow carrier`); `link_segment` is Link's
                        // hyperlink-support branch.
                        View(flex_direction: FlexDirection::Column, margin_left: 2u32) {
                            Text(
                                segments: Some(vec![
                                    StyledSegment::new(format!("{share_text} ")),
                                    link_segment(terms_url.to_string(), Some("Terms apply.".to_string()), None, None),
                                ]),
                                color: theme.inactive,
                                wrap: TextWrap::Wrap,
                            )
                        }
                        View {
                            Text(content: footer, color: theme.inactive, italic: true)
                        }
                    }
                }
            }
            .into_any()
        }
    }
}

fn render_ticket(pass: PassStatus, theme: Theme) -> AnyElement<'static> {
    if !pass.is_available {
        return element! {
            View(flex_direction: FlexDirection::Column, margin_right: 1u32) {
                Text(content: "┌─────────╱".to_string(), color: theme.inactive)
                Text(content: format!(" ) CC {TEARDROP_ASTERISK} ┊╱"), color: theme.inactive)
                Text(content: "└───────╱".to_string(), color: theme.inactive)
            }
        }
        .into_any();
    }

    // CC `Passes.tsx:188-192`: the middle row is one `<Text>` with a nested
    // claude-coloured asterisk, a single flow.
    let mut asterisk = StyledSegment::new(TEARDROP_ASTERISK);
    asterisk.styles.color = Some(theme.claude);
    let middle = vec![
        StyledSegment::new(" ) CC "),
        asterisk,
        StyledSegment::new(" ┊ ( "),
    ];
    element! {
        View(flex_direction: FlexDirection::Column, margin_right: 1u32) {
            Text(content: "┌──────────┐".to_string())
            Text(segments: Some(middle))
            Text(content: "└──────────┘".to_string())
        }
    }
    .into_any()
}
