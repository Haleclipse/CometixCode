//! Maps to: CC `utils/bash/specs/index.ts`: CC's own command specs, in its
//! order.

use super::registry::CommandSpec;

mod alias;
mod nohup;
mod pyright;
mod sleep;
mod srun;
mod time;
mod timeout;

pub static SPECS: [&CommandSpec; 7] = [
    &pyright::SPEC,
    &timeout::SPEC,
    &sleep::SPEC,
    &alias::SPEC,
    &nohup::SPEC,
    &time::SPEC,
    &srun::SPEC,
];
