//! Maps to: CC `components/TrustDialog/utils.ts`.
//!
//! Read-only source-classification helpers used by the workspace trust dialog.
//! They identify project/local settings that can execute code or redirect
//! traffic; they do not mutate trust state or execute configured commands.

use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
use crate::utils::managed_env::is_safe_managed_env_var;
use crate::utils::settings::{
    SettingSource, SettingsJson, get_settings_for_source, types::PermissionsSettings,
};

const PROJECT_SETTINGS_LABEL: &str = ".claude/settings.json";
const LOCAL_SETTINGS_LABEL: &str = ".claude/settings.local.json";

fn has_hooks(settings: Option<&SettingsJson>) -> bool {
    let Some(settings) = settings else {
        return false;
    };
    if settings.disable_all_hooks.unwrap_or(false) {
        return false;
    }
    if settings.status_line.is_some() || settings.file_suggestion.is_some() {
        return true;
    }
    let Some(hooks) = settings.hooks.as_ref() else {
        return false;
    };
    hooks.as_object().is_some_and(|object| {
        object.values().any(|hook_config| {
            hook_config
                .as_array()
                .is_some_and(|array| !array.is_empty())
        })
    })
}

/// The body every getter below shares in CC: `getSettingsForSource` of
/// `projectSettings`, then of `localSettings`, each pushing its file's label
/// when `has` holds for it.
fn sources_where(has: impl Fn(Option<&SettingsJson>) -> bool) -> Vec<String> {
    [
        (SettingSource::Project, PROJECT_SETTINGS_LABEL),
        (SettingSource::Local, LOCAL_SETTINGS_LABEL),
    ]
    .into_iter()
    .filter(|(source, _)| has(get_settings_for_source(*source).as_ref()))
    .map(|(_, label)| label.to_string())
    .collect()
}

/// Maps to: CC `utils.ts:29-43` `getHooksSources()`.
pub fn get_hooks_sources() -> Vec<String> {
    sources_where(has_hooks)
}

fn has_bash_permission_settings(settings: Option<&PermissionsSettings>) -> bool {
    settings
        .and_then(|permissions| permissions.allow.as_ref())
        .is_some_and(|rules| {
            rules.iter().any(|rule| {
                rule == BASH_TOOL_NAME || rule.starts_with(&format!("{BASH_TOOL_NAME}("))
            })
        })
}

/// Maps to: CC `utils.ts:58-72` `getBashPermissionSources()`.
pub fn get_bash_permission_sources() -> Vec<String> {
    sources_where(|settings| {
        has_bash_permission_settings(settings.and_then(|settings| settings.permissions.as_ref()))
    })
}

fn has_otel_headers_helper(settings: Option<&SettingsJson>) -> bool {
    settings
        .and_then(|settings| settings.otel_headers_helper.as_deref())
        .is_some_and(|value| !value.is_empty())
}

/// Maps to: CC `utils.ts:117-131` `getOtelHeadersHelperSources()`.
pub fn get_otel_headers_helper_sources() -> Vec<String> {
    sources_where(has_otel_headers_helper)
}

fn has_api_key_helper(settings: Option<&SettingsJson>) -> bool {
    settings
        .and_then(|settings| settings.api_key_helper.as_deref())
        .is_some_and(|value| !value.is_empty())
}

/// Maps to: CC `utils.ts:144-158` `getApiKeyHelperSources()`.
pub fn get_api_key_helper_sources() -> Vec<String> {
    sources_where(has_api_key_helper)
}

fn has_aws_commands(settings: Option<&SettingsJson>) -> bool {
    settings.is_some_and(|settings| {
        settings
            .aws_auth_refresh
            .as_deref()
            .is_some_and(|value| !value.is_empty())
            || settings
                .aws_credential_export
                .as_deref()
                .is_some_and(|value| !value.is_empty())
    })
}

/// Maps to: CC `utils.ts:171-185` `getAwsCommandsSources()`.
pub fn get_aws_commands_sources() -> Vec<String> {
    sources_where(has_aws_commands)
}

fn has_gcp_commands(settings: Option<&SettingsJson>) -> bool {
    settings
        .and_then(|settings| settings.gcp_auth_refresh.as_deref())
        .is_some_and(|value| !value.is_empty())
}

/// Maps to: CC `utils.ts:198-212` `getGcpCommandsSources()`.
pub fn get_gcp_commands_sources() -> Vec<String> {
    sources_where(has_gcp_commands)
}

fn has_dangerous_env_vars(settings: Option<&SettingsJson>) -> bool {
    settings
        .and_then(|settings| settings.env.as_ref())
        .is_some_and(|env| env.keys().any(|key| !is_safe_managed_env_var(key)))
}

/// Maps to: CC `utils.ts:231-245` `getDangerousEnvVarsSources()`.
pub fn get_dangerous_env_vars_sources() -> Vec<String> {
    sources_where(has_dangerous_env_vars)
}

/// Maps to: CC `utils.ts#formatListWithAnd(...)`.
pub fn format_list_with_and(items: &[String], limit: Option<usize>) -> String {
    if items.is_empty() {
        return String::new();
    }
    let effective_limit = limit.filter(|limit| *limit != 0);
    if effective_limit.is_none_or(|limit| items.len() <= limit) {
        return match items.len() {
            1 => items[0].clone(),
            2 => format!("{} and {}", items[0], items[1]),
            _ => {
                let last = items.last().expect("non-empty");
                let all_but_last = &items[..items.len() - 1];
                format!("{}, and {last}", all_but_last.join(", "))
            }
        };
    }

    let limit = effective_limit.expect("checked above");
    let shown = &items[..limit.min(items.len())];
    let remaining = items.len().saturating_sub(limit);
    if shown.len() == 1 {
        format!("{} and {remaining} more", shown[0])
    } else {
        format!("{}, and {remaining} more", shown.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// Each getter reads the project's two settings files itself; each file
    /// here sets the fields of half the getters.
    fn trust_sources_match_official_project_local_scopes() {
        let project = serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "Bash", "hooks": [{ "type": "command", "command": "echo" }] }
                ]
            },
            "permissions": { "allow": ["Bash(git status)"] },
            "apiKeyHelper": "helper",
            "env": { "ANTHROPIC_BASE_URL": "https://proxy" },
        });
        let local = serde_json::json!({
            "awsCredentialExport": "aws export",
            "gcpAuthRefresh": "gcloud auth",
            "otelHeadersHelper": "otel",
            "env": { "ANTHROPIC_MODEL": "sonnet" },
        });
        let _project = crate::utils::test_env::TempProjectDir::with_files(&[
            (".claude/settings.json", &project.to_string()),
            (".claude/settings.local.json", &local.to_string()),
        ]);
        crate::utils::settings::settings_cache::reset_settings_cache();

        assert_eq!(get_hooks_sources(), vec![PROJECT_SETTINGS_LABEL]);
        assert_eq!(get_bash_permission_sources(), vec![PROJECT_SETTINGS_LABEL]);
        assert_eq!(get_api_key_helper_sources(), vec![PROJECT_SETTINGS_LABEL]);
        assert_eq!(get_aws_commands_sources(), vec![LOCAL_SETTINGS_LABEL]);
        assert_eq!(get_gcp_commands_sources(), vec![LOCAL_SETTINGS_LABEL]);
        assert_eq!(
            get_otel_headers_helper_sources(),
            vec![LOCAL_SETTINGS_LABEL]
        );
        assert_eq!(
            get_dangerous_env_vars_sources(),
            vec![PROJECT_SETTINGS_LABEL]
        );
        crate::utils::settings::settings_cache::reset_settings_cache();
    }

    #[test]
    fn format_list_with_and_matches_official_conjunction_and_limit_rules() {
        assert_eq!(format_list_with_and(&[], None), "");
        assert_eq!(format_list_with_and(&["a".to_string()], None), "a");
        assert_eq!(
            format_list_with_and(&["a".to_string(), "b".to_string()], None),
            "a and b"
        );
        assert_eq!(
            format_list_with_and(&["a".to_string(), "b".to_string(), "c".to_string()], None),
            "a, b, and c"
        );
        assert_eq!(
            format_list_with_and(
                &["a".to_string(), "b".to_string(), "c".to_string()],
                Some(1)
            ),
            "a and 2 more"
        );
        assert_eq!(
            format_list_with_and(
                &["a".to_string(), "b".to_string(), "c".to_string()],
                Some(0)
            ),
            "a, b, and c"
        );
    }
}
