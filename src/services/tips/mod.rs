//! Maps to: CC `services/tips/` — spinner tip registry + scheduler.

pub mod tip_history;
pub mod tip_registry;
pub mod tip_scheduler;
pub mod types;

pub use tip_scheduler::{get_tip_to_show_on_spinner, record_shown_tip};
pub use types::{Tip, TipContext};
