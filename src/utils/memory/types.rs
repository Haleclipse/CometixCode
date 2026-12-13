//! Maps to CC `utils/memory/types.ts` (complete file).

/// Maps to CC `MEMORY_TYPE_VALUES` (`types.ts:3-10`): the memory types, with
/// `TeamMem` only under `feature('TEAMMEM')` (on in the production build). A
/// function, not a constant, because the build feature is read from the
/// feature table.
pub fn memory_type_values() -> Vec<&'static str> {
    let mut values = vec!["User", "Project", "Local", "Managed", "AutoMem"];
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::TeamMem,
    ) {
        values.push("TeamMem");
    }
    values
}
