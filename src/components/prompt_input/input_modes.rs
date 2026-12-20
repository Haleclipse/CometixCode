//! Maps to: CC `components/PromptInput/inputModes.ts:1-31`.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptInputMode {
    #[default]
    Prompt,
    Bash,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryMode {
    #[default]
    Prompt,
    Bash,
}

/// CC's `HistoryMode` is a subset of `PromptInputMode`: `onModeChange` takes
/// `getModeFromInput`'s result as it is.
impl From<HistoryMode> for PromptInputMode {
    fn from(mode: HistoryMode) -> Self {
        match mode {
            HistoryMode::Prompt => Self::Prompt,
            HistoryMode::Bash => Self::Bash,
        }
    }
}

pub fn prepend_mode_character_to_input(input: &str, mode: PromptInputMode) -> String {
    match mode {
        PromptInputMode::Bash => format!("!{input}"),
        PromptInputMode::Prompt => input.to_string(),
    }
}

pub fn get_mode_from_input(input: &str) -> HistoryMode {
    if input.starts_with('!') {
        HistoryMode::Bash
    } else {
        HistoryMode::Prompt
    }
}

pub fn get_value_from_input(input: &str) -> String {
    match get_mode_from_input(input) {
        HistoryMode::Prompt => input.to_string(),
        HistoryMode::Bash => input.get(1..).unwrap_or_default().to_string(),
    }
}

pub fn is_input_mode_character(input: &str) -> bool {
    input == "!"
}
