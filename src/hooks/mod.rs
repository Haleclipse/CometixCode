//! Maps to: CC hooks/ (85 files) — reusable stateful logic.
//! CC's custom hooks encapsulate cross-cutting concerns:
//!   useDoublePress    — time-based double-tap detection
//!   useExitOnCtrlCD   — double Ctrl-C/D exit with confirmation
//!   useTypeahead      — slash command suggestions + navigation
//!   useSearchInput    — filtered list search state
//!   useElapsedTime    — timer display for spinners
//! iocraft equivalent: functions that take `&mut Hooks` and call
//! use_state/use_terminal_events/use_future internally, returning
//! state + handlers — same pattern as React custom hooks.

pub mod file_suggestions;
pub mod notifs;
pub mod render_placeholder;
pub mod tool_permission;
pub mod unified_suggestions;
pub mod use_api_key_verification;
pub mod use_arrow_key_history;
pub mod use_background_task_navigation;
pub mod use_blink;
pub mod use_can_use_tool;
pub mod use_cancel_request;
pub mod use_chrome_extension_notification;
pub mod use_command_keybindings;
pub mod use_command_queue;
pub mod use_deferred_hook_messages;
pub mod use_diff_data;
pub mod use_diff_in_ide;
pub mod use_double_press;
pub mod use_elapsed_time;
pub mod use_exit_on_ctrl_cd;
pub mod use_exit_on_ctrl_cd_with_keybindings;
pub mod use_global_keybindings;
pub mod use_history_search;
pub mod use_ide_at_mentioned;
pub mod use_ide_connection_status;
pub mod use_ide_integration;
pub mod use_ide_selection;
pub mod use_inbox_poller;
pub mod use_input_buffer;
pub mod use_log_messages;
pub mod use_lsp_plugin_recommendation;
pub mod use_main_loop_model;
pub mod use_memory_usage;
pub mod use_merged_commands;
pub mod use_min_display_time;
pub mod use_notify_after_timeout;
pub mod use_official_marketplace_notification;
pub mod use_paste_handler;
pub mod use_plugin_recommendation_base;
pub mod use_pr_status;
pub mod use_prompt_suggestion;
pub mod use_prompts_from_claude_in_chrome;
pub mod use_queue_processor;
pub mod use_scheduled_tasks;
pub mod use_search_input;
pub mod use_session_backgrounding;
pub mod use_settings_change;
pub mod use_skills_change;
pub mod use_swarm_initialization;
pub mod use_swarm_permission_poller;
pub mod use_tasks_v2;
pub mod use_teammate_view_auto_exit;
pub mod use_text_input;
pub mod use_turn_diffs;
pub mod use_typeahead;
pub mod use_update_notification;
pub mod use_vim_input;

pub mod use_manage_plugins;
