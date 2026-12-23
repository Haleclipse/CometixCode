//! Maps to: CC `components/ShowInIDEPrompt.tsx`.

use crate::components::design_system::pane::Pane;
use crate::components::permissions::file_permission_dialog::permission_options::PermissionOption;
use crate::components::permissions::file_permission_dialog::use_file_permission_dialog::UseFilePermissionDialogResult;
use crate::components::permissions::file_permission_dialog::{
    FilePermissionSelect, file_permission_basename, file_permission_footer,
    file_permission_question, symlink_warning,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct ShowInIDEPromptProps {
    pub file_path: String,
    pub ide_name: String,
    pub symlink_target: Option<String>,
    /// CC's `options`, feedback texts, focused option and input modes, with
    /// their setters, which it gets one by one.
    pub file_dialog_result: Option<UseFilePermissionDialogResult>,
    pub on_change: Handler<(PermissionOption, Option<String>)>,
}

/// Maps to: CC `ShowInIDEPrompt` (`:29-102`): the file dialog while its change
/// is open in the editor, answered here or there.
#[component]
pub fn ShowInIDEPrompt(
    props: &mut ShowInIDEPromptProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let warning = props.symlink_target.as_deref().map(symlink_warning);
    let question = file_permission_question(
        "Do you want to make this edit to ",
        &file_permission_basename(&props.file_path),
    );
    let footer = props
        .file_dialog_result
        .as_ref()
        .map_or("", file_permission_footer);

    element! {
        Pane(color: Some(theme.permission)) {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                Text(
                    content: format!("Opened changes in {} ⧉", props.ide_name),
                    color: theme.permission,
                    weight: Weight::Bold,
                    wrap: TextWrap::Wrap,
                )
                #(warning.map(|warning| element! {
                    Text(content: warning, color: theme.warning, wrap: TextWrap::Wrap)
                }))
                #(crate::utils::ide::is_supported_vscode_terminal().then(|| element! {
                    Text(
                        content: "Save file to continue…".to_string(),
                        color: theme.inactive,
                        wrap: TextWrap::Wrap,
                    )
                }))
                View(flex_direction: FlexDirection::Column) {
                    Text(segments: Some(question), wrap: TextWrap::Wrap)
                    FilePermissionSelect(
                        file_dialog_result: props.file_dialog_result.clone(),
                        on_change: props.on_change.clone(),
                    )
                }
                View(margin_top: 1u32) {
                    Text(content: footer.to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                }
            }
        }
    }
}
