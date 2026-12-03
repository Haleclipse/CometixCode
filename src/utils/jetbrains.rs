//! Maps to: CC `utils/jetbrains.ts`.
//!
//! Only the synchronous cache read the startup status notices use is ported.
//! CC fills the cache from `isJetBrainsPluginInstalledCached` (`:171-180`),
//! whose one caller is `isIDEExtensionInstalled` (`ide.ts:874`) on the IDE
//! auto-install path (`ide.ts:1307`, `:1337`) that `useIDEIntegration` runs;
//! that path and the plugin-directory probes (`:6-148`) are not ported, so the
//! cache stays empty, as CC's is until that path resolves.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Maps to: CC `pluginInstalledCache` (`:150`), keyed by `IdeType`.
static PLUGIN_INSTALLED_CACHE: LazyLock<Mutex<HashMap<String, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Maps to: CC `isJetBrainsPluginInstalledCachedSync` (`:187-191`): the cached
/// result, `false` while there is none.
pub fn is_jetbrains_plugin_installed_cached_sync(ide_type: &str) -> bool {
    PLUGIN_INSTALLED_CACHE
        .lock()
        .ok()
        .and_then(|cache| cache.get(ide_type).copied())
        .unwrap_or(false)
}
