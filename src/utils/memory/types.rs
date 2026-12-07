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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::FeatureOverrideGuard;

    /// `TEAMMEM` is on in the production build (SrcRef `scripts/build.ts:84`).
    #[test]
    fn team_memory_is_a_memory_type_in_the_production_build() {
        assert_eq!(
            memory_type_values(),
            ["User", "Project", "Local", "Managed", "AutoMem", "TeamMem"]
        );
    }

    #[test]
    fn team_memory_is_no_memory_type_without_its_build_feature() {
        let _team_mem = FeatureOverrideGuard::set(FeatureFlag::TeamMem, false);
        assert_eq!(
            memory_type_values(),
            ["User", "Project", "Local", "Managed", "AutoMem"]
        );
    }
}
