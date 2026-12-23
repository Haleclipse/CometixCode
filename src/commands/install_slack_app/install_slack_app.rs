//! Maps to: CC `commands/install-slack-app/install-slack-app.ts`.

const SLACK_APP_URL: &str = "https://slack.com/marketplace/A08SF47R6P4-claude";

/// Maps to: CC `call()` (`install-slack-app.ts:8-30`).
pub async fn call() -> anyhow::Result<String> {
    crate::services::analytics::log_event("tengu_install_slack_app_clicked", serde_json::json!({}));

    // Track that user has clicked to install. A failed save fails the command,
    // before the browser, as CC's uncaught throw does.
    crate::utils::config::save_global_config(|current| {
        current.slack_app_install_count = Some(
            current
                .slack_app_install_count
                .unwrap_or(0)
                .saturating_add(1),
        );
    })?;

    // CC `openBrowser` answers false rather than throwing.
    let success = matches!(
        crate::utils::browser::open_browser(SLACK_APP_URL).await,
        Ok(true)
    );

    Ok(if success {
        "Opening Slack app installation page in browser…".to_string()
    } else {
        format!("Couldn't open browser. Visit: {SLACK_APP_URL}")
    })
}
