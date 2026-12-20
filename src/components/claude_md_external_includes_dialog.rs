//! Maps to: CC `components/ClaudeMdExternalIncludesDialog.tsx`.
//!
//! Dialog UI + choice callback. Project-config writes
//! (`hasClaudeMdExternalIncludesApproved` /
//! `hasClaudeMdExternalIncludesWarningShown`) are applied by
//! `interactive_helpers::apply_claude_md_external_includes_choice`, which
//! both mounts call from `on_done`: the setup screen (same TrustDialog
//! pattern) and `/config`'s ExternalIncludes submenu. Analytics omitted.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::dialog::Dialog;
use crate::utils::claudemd::ExternalClaudeMdInclude;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeMdExternalIncludesChoice {
    Yes,
    No,
}

impl ClaudeMdExternalIncludesChoice {
    pub fn value(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

/// Maps to: CC `components/ClaudeMdExternalIncludesDialog.tsx` `Select` options.
pub fn claude_md_external_includes_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Yes, allow external imports".to_string(),
            value: ClaudeMdExternalIncludesChoice::Yes.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "No, disable external imports".to_string(),
            value: ClaudeMdExternalIncludesChoice::No.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

fn choice_from_value(value: &str) -> ClaudeMdExternalIncludesChoice {
    match value {
        "yes" => ClaudeMdExternalIncludesChoice::Yes,
        _ => ClaudeMdExternalIncludesChoice::No,
    }
}

#[derive(Default, Props)]
pub struct ClaudeMdExternalIncludesDialogProps<'a> {
    pub on_done: HandlerMut<'a, ClaudeMdExternalIncludesChoice>,
    pub is_standalone_dialog: bool,
    pub external_includes: Vec<ExternalClaudeMdInclude>,
}

/// Maps to: CC `components/ClaudeMdExternalIncludesDialog.tsx`
/// `ClaudeMdExternalIncludesDialog`.
#[component]
pub fn ClaudeMdExternalIncludesDialog<'a>(
    props: &mut ClaudeMdExternalIncludesDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let focused_index = hooks.use_state(|| 0usize);
    let mut pending_choice = hooks.use_state(|| Option::<ClaudeMdExternalIncludesChoice>::None);
    let options = claude_md_external_includes_options();
    let option_count = options.len().max(1);
    let external_includes = props.external_includes.clone();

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
                _ => {}
            }
        }
    });

    let choice = { pending_choice.read().clone() };
    if let Some(choice) = choice {
        pending_choice.set(None);
        (props.on_done)(choice);
    }

    element! {
        Dialog(
            title: "Allow external CLAUDE.md file imports?".to_string(),
            color: Some(theme.warning),
            hide_border: !props.is_standalone_dialog,
            hide_input_guide: !props.is_standalone_dialog,
            on_cancel: move |_| {
                pending_choice.set(Some(ClaudeMdExternalIncludesChoice::No));
            },
        ) {
            Text(
                content: "This project's CLAUDE.md imports files outside the current working\ndirectory. Never allow this for third-party repositories.".to_string(),
                wrap: TextWrap::Wrap,
            )

            #(if external_includes.is_empty() {
                None
            } else {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "External imports:".to_string(), color: theme.inactive)
                        #(external_includes.into_iter().map(|include| element! {
                            Text(content: format!("  {}", include.path), color: theme.inactive, wrap: TextWrap::Wrap)
                        }))
                    }
                })
            })

            // CC `:78-82`: one `<Text dimColor>` flow — JSX folds the source
            // line break into a space — with the Link inline, taking the
            // `inactive` foreground, and a trailing `{' '}`.
            Text(
                segments: Some({
                    let mut text = StyledSegment::new("Important: Only use Claude Code with files you trust. Accessing untrusted files may pose security risks ");
                    text.styles.color = Some(theme.inactive);
                    let mut link = link_segment(
                        "https://code.claude.com/docs/en/security".to_string(),
                        None,
                        None,
                        None,
                    );
                    link.styles.color = Some(theme.inactive);
                    let mut trailing = StyledSegment::new(" ");
                    trailing.styles.color = Some(theme.inactive);
                    vec![text, link, trailing]
                }),
                wrap: TextWrap::Wrap,
            )

            Select(
                options: options,
                focused_index: focused_index.get().min(option_count - 1),
                visible_option_count: option_count,
                layout: SelectLayout::CompactVertical,
                hide_indexes: true,
            )
        }
    }
}
