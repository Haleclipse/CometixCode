//! Maps to: CC `services/tips/tipHistory.ts`.

use crate::utils::config::{load_global_config, save_global_config};

/// Maps to: CC `recordTipShown`.
pub fn record_tip_shown(tip_id: &str) {
    let num_startups = load_global_config().num_startups;
    let _ = save_global_config(|config| {
        let history = config.tips_history.get_or_insert_with(Default::default);
        if history.get(tip_id) == Some(&num_startups) {
            return;
        }
        history.insert(tip_id.to_string(), num_startups);
    });
}

/// Maps to: CC `getSessionsSinceLastShown` (`tipHistory.ts:12-17`).
/// `i64::MAX` stands for CC's `Infinity`, returned on `!lastShown`: no entry,
/// or an entry of 0. Otherwise `numStartups - lastShown`, which is negative
/// when the entry is ahead of the count.
pub fn get_sessions_since_last_shown(tip_id: &str) -> i64 {
    let config = load_global_config();
    match config
        .tips_history
        .as_ref()
        .and_then(|history| history.get(tip_id).copied())
    {
        None | Some(0) => i64::MAX,
        Some(last_shown) => config.num_startups as i64 - last_shown as i64,
    }
}
