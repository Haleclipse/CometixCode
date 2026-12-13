//! Maps to: CC `utils/settings/pluginOnlyPolicy.ts`.
//!
//! Source-aware strict plugin-only policy helpers. Managed policy can lock a
//! customization surface to plugin/admin-controlled sources; user/project/local
//! sources are then skipped at the caller boundary that knows the source.

/// Maps to: CC `CustomizationSurface`.
pub type CustomizationSurface = &'static str;

/// Maps to: CC `isRestrictedToPluginOnly(surface)` policy predicate with an
/// explicit policy value for deterministic tests and source-specific callers.
pub fn is_restricted_to_plugin_only_with_policy(
    surface: &str,
    policy: Option<&serde_json::Value>,
) -> bool {
    match policy {
        Some(serde_json::Value::Bool(true)) => true,
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .any(|item| item.as_str().is_some_and(|item| item == surface)),
        _ => false,
    }
}

/// Maps to: CC `utils/settings/pluginOnlyPolicy.ts#isRestrictedToPluginOnly`.
pub fn is_restricted_to_plugin_only(surface: &str) -> bool {
    let policy = crate::utils::settings::get_settings_for_source(
        crate::utils::settings::constants::SettingSource::Policy,
    )
    .and_then(|settings| settings.strict_plugin_only_customization);
    is_restricted_to_plugin_only_with_policy(surface, policy.as_ref())
}

/// Maps to: CC `utils/settings/pluginOnlyPolicy.ts#isSourceAdminTrusted`.
pub fn is_source_admin_trusted(source: &str) -> bool {
    matches!(
        source,
        "plugin" | "policySettings" | "built-in" | "builtin" | "bundled"
    )
}
