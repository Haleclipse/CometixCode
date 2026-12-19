//! Maps to: CC `hooks/useMainLoopModel.ts`.
//!
//! The returned value is a full model name that can be used directly in API
//! calls. Prefer this over [`crate::utils::model::model::get_main_loop_model`]
//! when the caller already has AppState model fields (including session
//! overrides) and needs alias → `ANTHROPIC_DEFAULT_*_MODEL` resolution.

use crate::utils::model::model::{get_default_main_loop_model_setting, parse_user_specified_model};

/// Maps to: CC `hooks/useMainLoopModel.ts` `useMainLoopModel()`.
///
/// Resolves `mainLoopModelForSession ?? mainLoopModel ?? defaultSetting`
/// through [`parse_user_specified_model`], matching the official React hook
/// (GrowthBook refresh re-render is not ported; env/settings already drive
/// alias targets via `ANTHROPIC_DEFAULT_*_MODEL`).
pub fn use_main_loop_model(
    main_loop_model: Option<&str>,
    main_loop_model_for_session: Option<&str>,
) -> String {
    // CC's `??` chain reads the default only when both fields are unset;
    // here an empty or blank field counts as unset too (`main.rs` stores the
    // initial model as CC's `|| null` does, `main.tsx:3068`).
    match main_loop_model_for_session
        .filter(|value| !value.trim().is_empty())
        .or_else(|| main_loop_model.filter(|value| !value.trim().is_empty()))
    {
        Some(setting) => parse_user_specified_model(setting),
        None => parse_user_specified_model(&get_default_main_loop_model_setting()),
    }
}

/// Convenience wrapper over AppState model fields.
///
/// Maps to the `useAppState(s => s.mainLoopModel*)` reads inside
/// CC `useMainLoopModel()`.
pub fn use_main_loop_model_from_app_state(
    main_loop_model: Option<&str>,
    main_loop_model_for_session: Option<&str>,
) -> String {
    use_main_loop_model(main_loop_model, main_loop_model_for_session)
}
