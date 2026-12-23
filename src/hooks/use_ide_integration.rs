//! Maps to: CC `hooks/useIDEIntegration.tsx`.

use crate::main::McpStartupConfig;
use crate::services::mcp::types::{ConfigScope, ScopedMcpServerConfig, Transport};
use crate::utils::env_utils::{is_env_defined_falsy, is_env_truthy};
use crate::utils::ide::DetectedIdeInfo;
use crate::utils::process_env::JsTruthy as _;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `useIDEIntegration` (`:25-88`): once mounted, looks for the one
/// running IDE that has this directory open and, where connecting by itself is
/// enabled, adds it to the MCP servers as `ide`, which connects it. Also shows
/// the onboarding in the terminal of a JetBrains IDE with the plugin.
///
/// `ideToInstallExtension` and `setIDEInstallationState` belong to installing
/// the extension, which is not done
/// ([`crate::utils::ide::initialize_ide_integration`]). Without a startup
/// config there is no MCP manager to connect anything, and no search.
pub fn use_ide_integration(
    hooks: &mut Hooks,
    auto_connect_ide_flag: bool,
    dynamic_mcp_config: State<Option<Arc<McpStartupConfig>>>,
    mut show_ide_onboarding: State<bool>,
) {
    let onboarding = hooks.use_const(|| Arc::new(async_channel::bounded::<()>(1)));
    let search = hooks.use_const(|| Arc::new(async_channel::bounded::<BoxFuture<'static, _>>(1)));
    // An effect, as in CC, so that all of it is under way before any future of
    // the first frame is polled: the startup notices wait for the plugin check.
    hooks.use_effect(
        {
            let on_show_ide_onboarding = onboarding.0.clone();
            let search = search.0.clone();
            move || {
                if dynamic_mcp_config.read().is_none() {
                    return;
                }
                let ide = crate::utils::ide::initialize_ide_integration(move || {
                    let _ = on_show_ide_onboarding.try_send(());
                });
                let _ = search.try_send(ide.boxed());
            }
        },
        (),
    );
    let search = search.1.clone();
    hooks.use_future(async move {
        if let Ok(ide) = search.recv().await
            && let Some(ide) = ide.await
            && is_auto_connect_enabled(auto_connect_ide_flag)
        {
            add_ide(dynamic_mcp_config, ide);
        }
    });
    let shows_onboarding = onboarding.1.clone();
    hooks.use_future(async move {
        if shows_onboarding.recv().await.is_ok() {
            show_ide_onboarding.set(true);
        }
    });
}

/// CC `:38-50` `autoConnectEnabled`. The port variable stands for the terminal
/// where tmux or screen has overwritten what identifies it.
fn is_auto_connect_enabled(auto_connect_ide_flag: bool) -> bool {
    let auto_connect = crate::utils::process_env::var("CLAUDE_CODE_AUTO_CONNECT_IDE");
    let is_asked_for = crate::utils::config::load_global_config()
        .auto_connect_ide
        .unwrap_or(false)
        || auto_connect_ide_flag
        || crate::utils::ide::is_supported_terminal()
        || crate::utils::process_env::var("CLAUDE_CODE_SSE_PORT")
            .truthy()
            .is_some()
        || is_env_truthy(auto_connect.as_deref());
    is_asked_for && !is_env_defined_falsy(auto_connect.as_deref())
}

/// CC `:56-73` `setDynamicMcpConfig(prev => …)`: an `ide` already there stays.
fn add_ide(mut dynamic_mcp_config: State<Option<Arc<McpStartupConfig>>>, ide: DetectedIdeInfo) {
    let Some(previous) = dynamic_mcp_config.read().clone() else {
        return;
    };
    if previous.dynamic.contains_key("ide") {
        return;
    }
    let mut next = (*previous).clone();
    next.dynamic
        .insert("ide".to_string(), ide_mcp_server_config(ide));
    dynamic_mcp_config.set(Some(Arc::new(next)));
}

/// The MCP server config of a detected IDE (CC `:63-70`, and
/// `commands/ide/ide.tsx:545-552`).
pub(crate) fn ide_mcp_server_config(ide: DetectedIdeInfo) -> ScopedMcpServerConfig {
    let mut config = ScopedMcpServerConfig::from_config(
        ConfigScope::Dynamic,
        &crate::utils::config::McpServerConfig::default(),
    );
    config.transport = if ide.url.starts_with("ws:") {
        Transport::WsIde
    } else {
        Transport::SseIde
    };
    config.url = Some(ide.url);
    config.ide_name = Some(ide.name);
    config.auth_token = ide.auth_token;
    config.ide_running_in_windows = Some(ide.ide_running_in_windows);
    config
}
