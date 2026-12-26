//! Maps to: CC `utils/backgroundHousekeeping.ts`: the background jobs a
//! session starts once — interactively on the first submit
//! (`REPL.tsx:5206-5210`), headless once MCP is up unless bare
//! (`main.tsx:3910-3916`).
//!
//! Of its jobs only the plugin autoupdate is ported, and its trigger is off
//! (`plugins::PLUGIN_AUTO_TRIGGERS_ENABLED`). Not ported: `initMagicDocs`,
//! `initSkillImprovement`, `initExtractMemories` (EXTRACT_MEMORIES),
//! `initAutoDream`, the deep-link protocol registration (LODESTONE), and the
//! ant-only daily npm-cache and old-version cleanup.
//!
//! @cometix offset: `runVerySlowOps`' age-based cleanups
//! (`cleanupOldMessageFilesInBackground`, `cleanupOldVersions`) are not run;
//! sessions are deleted one at a time (`utils/cleanup.rs` `delete_session`).

/// Maps to: CC `startBackgroundHousekeeping()`.
pub fn start_background_housekeeping() {
    if crate::utils::plugins::PLUGIN_AUTO_TRIGGERS_ENABLED {
        crate::utils::plugins::plugin_autoupdate::auto_update_marketplaces_and_plugins_in_background();
    }
}
