//! Maps to: CC `utils/backgroundHousekeeping.ts`: the background jobs a
//! session starts once — interactively on the first submit
//! (`REPL.tsx:5206-5210`), headless once MCP is up unless bare
//! (`main.tsx:3912-3916`).
//!
//! Of its jobs auto-dream and the plugin autoupdate are ported, the latter's
//! trigger off (`plugins::PLUGIN_AUTO_TRIGGERS_ENABLED`); the body lists the
//! others where CC starts them.

/// Maps to: CC `backgroundHousekeeping.ts:31-94` `startBackgroundHousekeeping()`.
pub fn start_background_housekeeping() {
    // CC `:32` `void initMagicDocs()` — not ported (services/MagicDocs).
    // CC `:33` `void initSkillImprovement()` — not ported
    // (utils/hooks/skillImprovement).
    // CC `:34-36` `initExtractMemories()` (EXTRACT_MEMORIES) — not ported:
    // `services/extract_memories` holds only auto-dream's permission check.
    // CC `:37`.
    crate::services::auto_dream::auto_dream::init_auto_dream();

    // CC `:38` `void autoUpdateMarketplacesAndPluginsInBackground()`.
    // @cometix offset: the trigger is off (`PLUGIN_AUTO_TRIGGERS_ENABLED`).
    if crate::utils::plugins::PLUGIN_AUTO_TRIGGERS_ENABLED {
        crate::utils::plugins::plugin_autoupdate::auto_update_marketplaces_and_plugins_in_background();
    }

    // CC `:39-41` `ensureDeepLinkProtocolRegistered()` (LODESTONE,
    // interactive) — not ported (utils/deepLink).

    // CC `:43-79` `runVerySlowOps`, 10 minutes after start and again while
    // the user is active: `cleanupOldMessageFilesInBackground()` then
    // `cleanupOldVersions()`.
    // @cometix offset: these age-based cleanups are not run; sessions are
    // deleted one at a time (`utils/cleanup.rs` `delete_session`).

    // CC `:84-93` the ant-only daily `cleanupNpmCacheForAnthropicPackages()`
    // and `cleanupOldVersionsThrottled()` — not ported, with the age-based
    // cleanups above.
}
