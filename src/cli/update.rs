//! `claude update`.
//! Maps to: CC `cli/update.ts`.
//!
//! `@cometix offset:` nothing publishes builds of this port, so every build is
//! handled as CC handles a development build
//! ([`crate::utils::config::INSTALLATION_IS_DEVELOPMENT_BUILD`], which also
//! makes the diagnostic's installation type `development`): the diagnostic is
//! reported and nothing is checked, downloaded or written. CC records the install method
//! first (`:76-106`) in the config file it shares with this port, which is not
//! done; its package manager, npm and native updates (`:117-421`) are not
//! ported.

use crate::constants::product::VERSION;
use crate::utils::debug::log_for_debugging;
use std::io::Write as _;

/// Maps to: CC `update` (`update.ts:30-115`).
pub fn update() -> i32 {
    crate::services::analytics::log_event("tengu_update_check", serde_json::json!({}));
    println!("Current version: {VERSION}");
    let channel = crate::utils::settings::get_initial_settings()
        .auto_updates_channel
        .unwrap_or_else(|| "latest".to_string());
    println!("Checking for updates to {channel} version...");

    log_for_debugging("update: Starting update check");
    log_for_debugging("update: Running diagnostic");
    let diagnostic = crate::utils::doctor_diagnostic::get_doctor_diagnostic();
    let installation_type = diagnostic.installation_type.as_str();
    log_for_debugging(&format!("update: Installation type: {installation_type}"));
    log_for_debugging(&format!(
        "update: Config install method: {}",
        diagnostic.config_install_method
    ));

    if diagnostic.multiple_installations.len() > 1 {
        println!(
            "\n{}",
            chalk::yellow("Warning: Multiple installations found")
        );
        for install in &diagnostic.multiple_installations {
            let current = if install.install_type == installation_type {
                " (currently running)"
            } else {
                ""
            };
            println!("- {} at {}{current}", install.install_type, install.path);
        }
    }

    if !diagnostic.warnings.is_empty() {
        println!();
        for warning in &diagnostic.warnings {
            log_for_debugging(&format!("update: Warning detected: {}", warning.issue));
            log_for_debugging(&format!("update: Showing warning: {}", warning.issue));
            print!(
                "{}{}",
                chalk::yellow(&format!("Warning: {}\n", warning.issue)),
                chalk::bold(&format!("Fix: {}\n", warning.fix))
            );
        }
    }

    println!(
        "\n{}",
        chalk::yellow("Warning: Cannot update development build")
    );
    let _ = std::io::stdout().flush();
    crate::utils::graceful_shutdown::graceful_shutdown(1, "other");
    1
}
