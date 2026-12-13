//! Maps to: CC `components/sandbox/SandboxDoctorSection.tsx`.
//!
//! Doctor-only sandbox status panel. The official component reads
//! `SandboxManager.isSupportedPlatform()`, `isSandboxEnabledInSettings()`, and
//! `checkDependencies()`. This port uses the safe read-only sandbox adapter
//! equivalents: no sandbox runtime is initialized and no commands are wrapped.

use crate::utils::sandbox::sandbox_adapter::{
    SandboxDependencyCheck, check_dependencies_readonly, get_sandbox_enabled_setting,
};
use crate::utils::settings::types::SettingsJson;
use iocraft::prelude::*;

/// Maps to CC `SandboxManager.isSupportedPlatform()` as consumed by Doctor.
pub fn sandbox_doctor_is_supported_platform() -> bool {
    cfg!(target_os = "macos") || cfg!(target_os = "linux")
}

/// Maps to CC `SandboxDoctorSection` render gating.
pub fn sandbox_doctor_should_render(
    supported_platform: bool,
    sandbox_enabled: bool,
    dep_check: &SandboxDependencyCheck,
) -> bool {
    supported_platform
        && sandbox_enabled
        && (!dep_check.errors.is_empty() || !dep_check.warnings.is_empty())
}

#[derive(Default, Props)]
pub struct SandboxDoctorSectionProps {
    /// Optional explicit dependency snapshot for tests/Doctor callers that have
    /// already performed the official safe read-only check.
    pub dependency_check: Option<SandboxDependencyCheck>,
    /// Optional settings snapshot. When omitted, mirrors CC by reading current
    /// merged settings at render time.
    pub settings: Option<SettingsJson>,
    pub supported_platform: Option<bool>,
}

#[component]
pub fn SandboxDoctorSection(
    props: &SandboxDoctorSectionProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let supported_platform = props
        .supported_platform
        .unwrap_or_else(sandbox_doctor_is_supported_platform);
    let settings = props
        .settings
        .clone()
        .unwrap_or_else(crate::utils::settings::get_initial_settings);
    let sandbox_enabled = get_sandbox_enabled_setting(&settings);
    let dep_check = props
        .dependency_check
        .clone()
        .unwrap_or_else(check_dependencies_readonly);

    if !sandbox_doctor_should_render(supported_platform, sandbox_enabled, &dep_check) {
        return element! { View {} }.into_any();
    }

    let has_errors = !dep_check.errors.is_empty();
    let status_text = if has_errors {
        "Missing dependencies"
    } else {
        "Available (with warnings)"
    };
    let status_color = if has_errors {
        theme.error
    } else {
        theme.warning
    };

    element! {
        View(flex_direction: FlexDirection::Column) {
            Text(content: "Sandbox".to_string(), weight: Weight::Bold)
            View(flex_direction: FlexDirection::Row) {
                Text(content: "└ Status: ".to_string(), wrap: TextWrap::NoWrap)
                Text(content: status_text.to_string(), color: status_color, wrap: TextWrap::NoWrap)
            }
            #(dep_check.errors.into_iter().map(|error| element! {
                Text(content: format!("└ {error}"), color: theme.error, wrap: TextWrap::Wrap)
            }))
            #(dep_check.warnings.into_iter().map(|warning| element! {
                Text(content: format!("└ {warning}"), color: theme.warning, wrap: TextWrap::Wrap)
            }))
            #(if has_errors {
                Some(element! { Text(content: "└ Run /sandbox for install instructions".to_string(), color: theme.inactive) })
            } else {
                None
            })
        }
    }.into_any()
}
