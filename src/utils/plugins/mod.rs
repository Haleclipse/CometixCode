//! Plugin utilities.
//!
//! Maps to: CC `utils/plugins/`.

/// @cometix offset: plugin automation is ported but its automatic triggers
/// are off — the official marketplace auto-install and the background
/// installation of declared marketplaces when the REPL starts, the
/// marketplace and plugin autoupdate of the background housekeeping, and the
/// startup `initializeVersionedPlugins` migration with the orphaned plugin
/// version GC after it (`main.rs`, `cli/print.rs`). The
/// plugin directories and `known_marketplaces.json` are shared with CC, so
/// each would change the plugins CC runs. Each trigger keeps its CC call
/// site behind this constant. Registered in `docs/NOT_PORTING.md`.
pub const PLUGIN_AUTO_TRIGGERS_ENABLED: bool = false;

pub mod fetch_telemetry;
pub mod git_availability;
pub mod headless_plugin_install;
pub mod hint_recommendation;
pub mod install_counts;
pub mod installed_plugins_manager;
pub mod load_plugin_agents;
pub mod load_plugin_hooks;
pub mod load_plugin_output_styles;
pub mod lsp_plugin_integration;
pub mod lsp_recommendation;
pub mod managed_plugins;
pub mod marketplace_helpers;
pub mod marketplace_manager;
pub mod mcp_plugin_integration;
pub mod mcpb_handler;
pub mod official_marketplace;
pub mod official_marketplace_startup_check;
pub mod orphaned_plugin_filter;
pub mod perform_startup_checks;
pub mod plugin_directories;
pub mod plugin_identifier;
pub mod plugin_installation_helpers;
pub mod plugin_loader;
pub mod plugin_options_storage;
pub mod plugin_policy;
pub mod reconciler;
pub mod schemas;
pub mod validate_plugin;

pub mod add_dir_plugin_settings;
pub mod official_marketplace_gcs;

pub mod cache_utils;
pub mod dependency_resolver;
pub mod parse_marketplace_input;
pub mod plugin_flagging;
pub mod plugin_versioning;

pub mod zip_cache;
pub mod zip_cache_adapters;

pub mod plugin_blocklist;

pub mod plugin_autoupdate;

pub mod plugin_startup_check;
pub mod refresh;

pub mod walk_plugin_markdown;

pub mod load_plugin_commands;
