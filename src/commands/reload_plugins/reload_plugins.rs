//! Maps to: CC `commands/reload-plugins/reload-plugins.ts`.

/// Maps to: CC `reload-plugins.ts:10-62#call`.
/// L1: the sole `{type:'text', value}` return variant is the returned String;
/// the processSlashCommand owner constructs the transcript rows.
pub async fn call(store: &crate::state::store::AppStore) -> anyhow::Result<String> {
    // Partial: CC :24-38 gates redownloadUserSettings/notifyChange behind
    // DOWNLOAD_USER_SETTINGS + remote mode. That build feature and the
    // services/settingsSync owner are not ported. This local-only path does
    // not claim to re-pull remote user settings or issue a replacement request.

    #[cfg(not(test))]
    let r = crate::utils::plugins::refresh::refresh_active_plugins(store).await?;
    #[cfg(test)]
    let r = if let Some(result) = TEST_REFRESH_RESULT.with(|slot| slot.borrow_mut().take()) {
        result?
    } else {
        crate::utils::plugins::refresh::refresh_active_plugins(store).await?
    };

    let parts = [
        n(r.enabled_count, "plugin"),
        n(r.command_count, "skill"),
        n(r.agent_count, "agent"),
        n(r.hook_count, "hook"),
        n(r.mcp_count, "plugin MCP server"),
        n(r.lsp_count, "plugin LSP server"),
    ];
    let mut msg = format!("Reloaded: {}", parts.join(" · "));
    if r.error_count > 0 {
        msg.push_str(&format!(
            "\n{} during load. Run /doctor for details.",
            n(r.error_count, "error")
        ));
    }
    Ok(msg)
}

/// Maps to: CC `reload-plugins.ts:65-67#n`.
fn n(count: usize, noun: &str) -> String {
    format!(
        "{count} {}",
        crate::utils::string_utils::plural(count, noun, None)
    )
}

#[cfg(test)]
thread_local! {
    // Test-only imported refresh dependency. The command body and output
    // branches remain production code; normal tests without a fixture use
    // the real refresh implementation.
    static TEST_REFRESH_RESULT: std::cell::RefCell<Option<anyhow::Result<crate::utils::plugins::refresh::RefreshActivePluginsResult>>> = const { std::cell::RefCell::new(None) };
}
