//! Maps to CC `commands/review/ultrareviewEnabled.ts` (complete file).

/// Maps to CC `isUltrareviewEnabled` (`:8-14`): the runtime gate for
/// `/ultrareview`, true only when GrowthBook `tengu_review_bughunter_config`
/// carries `enabled: true`. Its fallback is `null`, which the feature table
/// freezes as off.
pub fn is_ultrareview_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::UltrareviewConfig,
    )
}
