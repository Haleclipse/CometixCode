//! Maps to: CC `types/command.ts`.

/// How a local command UI's result is shown.
///
/// Maps to: CC `types/command.ts:107` `CommandResultDisplay`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandResultDisplay {
    Skip,
    System,
    User,
}

/// What a local command UI (CC local-jsx) hands its `onDone`.
///
/// Maps to: CC `types/command.ts:117-126` `LocalJSXCommandOnDone`'s
/// arguments: `(result?, { display, shouldQuery, metaMessages })`, which
/// `processSlashCommand.tsx:735-813` turns into rows. `display: None` is
/// CC's default (`'user'`). Seam: `nextInput`/`submitNextInput` are not
/// carried; no port caller passes them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalCommandUiDone {
    pub result: Option<String>,
    pub display: Option<CommandResultDisplay>,
    pub should_query: bool,
    pub meta_messages: Vec<String>,
}

/// Maps to: CC `types/command.ts::ResumeEntrypoint`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeEntrypoint {
    CliFlag,
    SlashCommandPicker,
    SlashCommandSessionId,
    SlashCommandTitle,
    Fork,
}
