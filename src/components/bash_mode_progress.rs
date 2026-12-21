//! Maps to: CC `components/BashModeProgress.tsx`.

use crate::components::message_response::MessageResponse;
use crate::components::messages::UserBashInputMessage;
use crate::components::shell::ShellProgressMessage;
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BashModeShellProgress {
    pub output: String,
    pub full_output: String,
    pub elapsed_time_seconds: Option<u64>,
    pub total_lines: Option<usize>,
    pub total_bytes: Option<u64>,
    pub timeout_ms: Option<u64>,
}

#[derive(Default, Props)]
pub struct BashModeProgressProps {
    pub input: String,
    pub progress: Option<BashModeShellProgress>,
    pub verbose: bool,
}

/// Maps to: CC `components/BashModeProgress.tsx#BashModeProgress`.
#[component]
pub fn BashModeProgress(
    props: &BashModeProgressProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let progress = props.progress.clone();
    // CC `BashTool/UI.tsx:145` `<Text dimColor>Running…</Text>` is ThemedText:
    // the `inactive` foreground, not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            UserBashInputMessage(command: props.input.clone(), add_margin: false)
            // CC passes `fullOutput`, `output`, `elapsedTimeSeconds` and
            // `totalLines` only: no byte count and no timeout.
            #(if let Some(progress) = progress {
                element! {
                    ShellProgressMessage(
                        full_output: progress.full_output,
                        output: progress.output,
                        elapsed_time_seconds: progress.elapsed_time_seconds,
                        total_lines: progress.total_lines,
                        verbose: props.verbose,
                    )
                }.into_any()
            } else {
                // CC `BashTool.renderToolUseProgressMessage([])`.
                element! {
                    MessageResponse(content: "Running…".to_string(), color: Some(inactive), height: Some(1u32))
                }.into_any()
            })
        }
    }
}
