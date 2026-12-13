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
