//! Maps to: CC `services/autoDream/config.ts`.

/// Maps to: CC `config.ts:13-21` `isAutoDreamEnabled`: the `autoDreamEnabled`
/// setting when it is set, else GrowthBook `tengu_onyx_plover`'s `enabled`
/// (a feature-switch entry, frozen at CC's fallback).
pub fn is_auto_dream_enabled() -> bool {
    if let Some(setting) = crate::utils::settings::get_initial_settings().auto_dream_enabled {
        return setting;
    }
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::AutoDream,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{IsolatedModelOptions, TEST_ENV_LOCK, TempProjectDir};

    /// CC `:13-21`: the setting either way when set; unset, the GrowthBook
    /// default, off — whether or not auto-memory is on.
    #[test]
    fn auto_dream_follows_the_setting_then_the_growthbook_default() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The merged settings take in the project's too; an empty project
        // keeps this repository's own `.claude/` out of them.
        let _project = TempProjectDir::with_files(&[]);
        for (settings, expected) in [
            (serde_json::json!({ "autoDreamEnabled": true }), true),
            (
                serde_json::json!({ "autoDreamEnabled": true, "autoMemoryEnabled": false }),
                true,
            ),
            (serde_json::json!({ "autoDreamEnabled": false }), false),
            (serde_json::json!({}), false),
        ] {
            let _home = IsolatedModelOptions::new(settings.clone());
            assert_eq!(is_auto_dream_enabled(), expected, "{settings}");
        }
    }
}
