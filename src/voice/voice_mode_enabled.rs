//! Maps to: CC `voice/voiceModeEnabled.ts`.
//!
//! The official module combines the build-time `feature('VOICE_MODE')` guard,
//! OAuth-token auth, and GrowthBook kill-switch `tengu_amber_quartz_disabled`.
//! Cometix keeps the same boundary for visibility decisions only: it does not
//! start voice streams, refresh OAuth tokens, write settings, query GrowthBook,
//! or log analytics.

use crate::utils::feature_flags::{FeatureFlag, feature_enabled};

/// Maps to: CC `voice/voiceModeEnabled.ts:16-23`
/// `isVoiceGrowthBookEnabled`.
pub fn is_voice_growth_book_enabled() -> bool {
    cfg!(feature = "voice_mode") && !feature_enabled(FeatureFlag::VoiceModeDisabledKillswitch)
}

/// Maps to: CC `voice/voiceModeEnabled.ts:32-44` `hasVoiceAuth`.
pub fn has_voice_auth() -> bool {
    if !crate::utils::auth::is_anthropic_auth_enabled() {
        return false;
    }
    crate::utils::auth::get_claude_ai_oauth_tokens()
        .is_some_and(|tokens| !tokens.access_token.is_empty())
}

/// Maps to: CC `voice/voiceModeEnabled.ts:52-54` `isVoiceModeEnabled`.
pub fn is_voice_mode_enabled() -> bool {
    has_voice_auth() && is_voice_growth_book_enabled()
}
