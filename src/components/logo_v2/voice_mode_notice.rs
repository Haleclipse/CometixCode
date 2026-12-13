//! Maps to: CC `components/LogoV2/VoiceModeNotice.tsx`.
//!
//! The official component is feature-gated and increments
//! `voiceNoticeSeenCount` when shown. Cometix preserves the predicate and
//! render boundary as pure inputs; no settings/global-config writes occur here.

use super::animated_asterisk::AnimatedAsterisk;
use iocraft::prelude::*;

pub const VOICE_MODE_NOTICE_MAX_SHOW_COUNT: u32 = 3;

#[derive(Default, Props)]
pub struct VoiceModeNoticeProps {
    pub feature_enabled: bool,
    pub voice_mode_enabled: bool,
    pub settings_voice_enabled: bool,
    pub voice_notice_seen_count: u32,
    pub opus_1m_merge_notice_should_show: bool,
}

pub fn should_show_voice_mode_notice(
    feature_enabled: bool,
    voice_mode_enabled: bool,
    settings_voice_enabled: bool,
    voice_notice_seen_count: u32,
    opus_1m_merge_notice_should_show: bool,
) -> bool {
    feature_enabled
        && voice_mode_enabled
        && !settings_voice_enabled
        && voice_notice_seen_count < VOICE_MODE_NOTICE_MAX_SHOW_COUNT
        && !opus_1m_merge_notice_should_show
}

#[component]
pub fn VoiceModeNotice(
    props: &VoiceModeNoticeProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let show = should_show_voice_mode_notice(
        props.feature_enabled,
        props.voice_mode_enabled,
        props.settings_voice_enabled,
        props.voice_notice_seen_count,
        props.opus_1m_merge_notice_should_show,
    );

    element! {
        Fragment {
            #(show.then(|| element! {
                View(padding_left: 2u32, flex_direction: FlexDirection::Row) {
                    AnimatedAsterisk
                    Text(content: " Voice mode is now available · /voice to enable".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                }
            }))
        }
    }
}
