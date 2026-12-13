//! Maps to: CC `replLauncher.tsx`.
//!
//! CC awaits `showSetupScreens(...)` in `main.tsx` before calling
//! `launchRepl(...)`. The retained setup phase therefore lives in `main.rs`;
//! this module owns only the provider-only [`App`] launch.

use crate::components::app::{App, AppChildren};
use crate::screens::repl::ReplProps;
use crate::state::store::AppStore;
use iocraft::prelude::*;

/// Maps to: CC `replLauncher.tsx#launchRepl`.
///
/// Scoped contexts carry shared descendant services; immutable REPL launch
/// input remains a direct, strongly typed prop and never enters AppState.
pub fn launch_repl(app_store: AppStore, repl_props: ReplProps) -> AnyElement<'static> {
    let children = AppChildren::new(move || repl_props.clone().into_element());
    // Maps to: CC `replLauncher.tsx` `<App initialState={…}>` — the store is a
    // typed prop, not an ambient context.
    element! {
        App(
            app_store: Some(app_store),
            children: children,
        )
    }
    .into_any()
}
