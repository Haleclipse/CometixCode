//! Maps to: CC `hooks/notifs/` notification producer hooks.

pub mod auto_mode_unavailable;
pub mod can_switch_to_existing_subscription;
pub mod deprecation_warning;
pub mod env_hook;
pub mod external_editor_hint;
// Cometix-specific deviation: CC `useFastModeNotification.tsx` has no
// counterpart, as under the fast mode deviation (`utils/fast_mode.rs`) there
// is no org status, overage rejection or cooldown for it to report.
pub mod ide_status_indicator;
pub mod install_messages;
pub mod mcp_connectivity_status;
pub mod rate_limit_warning;
pub mod settings_errors;
pub mod startup;
pub mod statusline;
pub mod use_lsp_initialization_notification;
pub mod use_plugin_autoupdate_notification;
pub mod use_plugin_installation_status;
pub mod use_startup_notification;
pub mod use_teammate_shutdown_notification;
