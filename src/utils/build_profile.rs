//! Compile-time distribution profile and internal-capability projection.
//!
//! Maps to CC checks of `process.env.USER_TYPE`, which CC's build folds to a
//! constant (`scripts/build.ts:149-153` defines it as `'external'`), transformed
//! for Rust into a Cargo build feature. External is the safe/default
//! distribution; `--features anthropic_internal` produces the
//! Anthropic-internal build.
//!
//! L1 contract: production code must not infer distribution identity from the
//! process environment. Consumers ask for a semantic capability so future
//! internal capabilities can be separated without another repository-wide
//! audience-check migration, and every check goes through [`build_audience`]
//! (directly or via [`has_internal_capability`]) rather than `cfg!` or
//! `#[cfg]` on the feature. That keeps both audiences' branches compiled in
//! every build, and lets a test stand in for the other audience with
//! `test_env::AudienceOverrideGuard`, the way `FeatureOverrideGuard` covers
//! build features, so one test build covers both. Production builds still
//! read only the compile-time constant.

/// Compile-time distribution audience.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuildAudience {
    External,
    AnthropicInternal,
}

impl BuildAudience {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::AnthropicInternal => "ant",
        }
    }

    pub const fn is_external(self) -> bool {
        matches!(self, Self::External)
    }

    pub const fn is_internal(self) -> bool {
        matches!(self, Self::AnthropicInternal)
    }
}

/// Named capabilities that CC gates on its internal-user distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InternalCapability {
    AgentSwarms,
    Api,
    Authentication,
    Commands,
    Context,
    ManagedConfiguration,
    Models,
    Permissions,
    Prompts,
    Speculation,
    TelemetryPayloads,
    Tools,
    Ui,
}

/// The audience this binary was built for. Constant in production; in tests
/// the latest live `test_env::AudienceOverrideGuard` takes precedence, and
/// without one `COMETIX_TEST_DEFAULT_AUDIENCE=ant` (`just test-ant`) makes the
/// default the internal audience.
#[inline]
#[cfg_attr(test, track_caller)]
pub fn build_audience() -> BuildAudience {
    #[cfg(test)]
    if let Some(audience) = crate::utils::test_env::audience_override() {
        return audience;
    }
    #[cfg(test)]
    crate::utils::test_env::note_unguarded_audience_read(std::panic::Location::caller());
    #[cfg(test)]
    if crate::utils::process_env::test_default_audience_is_internal() {
        return BuildAudience::AnthropicInternal;
    }
    if cfg!(feature = "anthropic_internal") {
        BuildAudience::AnthropicInternal
    } else {
        BuildAudience::External
    }
}

/// Pure capability projection used by tests that need to cover both profiles.
pub const fn audience_has_internal_capability(
    audience: BuildAudience,
    _capability: InternalCapability,
) -> bool {
    audience.is_internal()
}

/// Returns whether this binary includes the requested internal capability.
#[inline]
#[cfg_attr(test, track_caller)]
pub fn has_internal_capability(capability: InternalCapability) -> bool {
    audience_has_internal_capability(build_audience(), capability)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_is_the_safe_default_unless_internal_cargo_feature_is_enabled() {
        assert_eq!(
            build_audience(),
            if cfg!(feature = "anthropic_internal")
                || crate::utils::process_env::test_default_audience_is_internal()
            {
                BuildAudience::AnthropicInternal
            } else {
                BuildAudience::External
            }
        );
    }

    #[test]
    fn an_audience_override_lasts_while_its_guard_is_held() {
        use crate::utils::test_env::AudienceOverrideGuard;
        let compiled = build_audience();
        {
            let _internal = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
            assert_eq!(build_audience(), BuildAudience::AnthropicInternal);
            assert!(has_internal_capability(InternalCapability::Tools));
            {
                let _external = AudienceOverrideGuard::set(BuildAudience::External);
                assert_eq!(build_audience(), BuildAudience::External);
                assert!(!has_internal_capability(InternalCapability::Tools));
            }
            assert_eq!(build_audience(), BuildAudience::AnthropicInternal);
        }
        assert_eq!(build_audience(), compiled);
    }

    #[test]
    fn typed_capability_projection_covers_both_distribution_profiles() {
        for capability in [
            InternalCapability::AgentSwarms,
            InternalCapability::Api,
            InternalCapability::Authentication,
            InternalCapability::Commands,
            InternalCapability::Context,
            InternalCapability::ManagedConfiguration,
            InternalCapability::Models,
            InternalCapability::Permissions,
            InternalCapability::Prompts,
            InternalCapability::Speculation,
            InternalCapability::TelemetryPayloads,
            InternalCapability::Tools,
            InternalCapability::Ui,
        ] {
            assert!(!audience_has_internal_capability(
                BuildAudience::External,
                capability
            ));
            assert!(audience_has_internal_capability(
                BuildAudience::AnthropicInternal,
                capability
            ));
        }
    }

    #[test]
    fn persisted_audience_strings_remain_cc_compatible() {
        assert_eq!(BuildAudience::External.as_str(), "external");
        assert_eq!(BuildAudience::AnthropicInternal.as_str(), "ant");
    }
}
