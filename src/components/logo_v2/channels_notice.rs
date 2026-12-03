//! Maps to: CC `components/LogoV2/ChannelsNotice.tsx`.
//!
//! Mounted by LogoV2 behind `feature('KAIROS') || feature('KAIROS_CHANNELS')`
//! (`LogoV2.tsx:54-63`).

use std::collections::HashSet;

use iocraft::prelude::*;

use crate::bootstrap::state::ChannelEntry;
use crate::services::mcp::channel_allowlist::is_channels_enabled;
use crate::services::mcp::channel_notification::{
    ChannelAllowlistSource, EffectiveChannelAllowlist,
    allowed_channel_plugins_from_settings_values, get_effective_channel_allowlist,
};
use crate::services::mcp::types::ConfigScope;
use crate::utils::settings::{SettingSource, get_settings_for_source};

/// Maps to: CC `Unmatched` (`:143`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Unmatched {
    entry: ChannelEntry,
    why: String,
}

/// The value of CC's mount-time `useState` (`:33-60`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ChannelsNoticeState {
    channels: Vec<ChannelEntry>,
    disabled: bool,
    no_auth: bool,
    policy_blocked: bool,
    list: String,
    unmatched: Vec<Unmatched>,
}

/// CC `:33-60`: every read once, at mount. The notice enters scrollback
/// right after the logo, so a later re-render must not flip its branch.
fn read_channels_notice_state() -> ChannelsNoticeState {
    let channels = crate::bootstrap::state::get_allowed_channels();
    if channels.is_empty() {
        return ChannelsNoticeState::default();
    }
    let list = channels
        .iter()
        .map(format_entry)
        .collect::<Vec<_>>()
        .join(", ");
    let sub = crate::utils::auth::get_subscription_type();
    let managed = matches!(sub.as_deref(), Some("team" | "enterprise"));
    let policy = get_settings_for_source(SettingSource::Policy);
    let allowlist = get_effective_channel_allowlist(
        sub.as_deref(),
        policy
            .as_ref()
            .and_then(|policy| policy.allowed_channel_plugins.as_deref())
            .map(|values| allowed_channel_plugins_from_settings_values(Some(values))),
    );
    ChannelsNoticeState {
        disabled: !is_channels_enabled(),
        no_auth: crate::utils::auth::get_claude_ai_oauth_tokens()
            .is_none_or(|tokens| tokens.access_token.is_empty()),
        policy_blocked: managed
            && policy.as_ref().and_then(|policy| policy.channels_enabled) != Some(true),
        list,
        unmatched: find_unmatched(&channels, &allowlist),
        channels,
    }
}

/// Maps to: CC `ChannelsNotice.tsx:25-135`.
#[component]
pub fn ChannelsNotice(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let state = hooks.use_state(read_channels_notice_state);
    let state = state.read();
    if state.channels.is_empty() {
        return element! { Fragment }.into_any();
    }

    // When both flags are passed, the list mixes entries and a single flag
    // name would be wrong for half of it. entry.dev distinguishes origin.
    let has_non_dev = state.channels.iter().any(|channel| !channel.is_dev());
    let has_dev_channels = crate::bootstrap::state::get_has_dev_channels();
    let flag = if has_dev_channels && has_non_dev {
        "Channels"
    } else if has_dev_channels {
        "--dangerously-load-development-channels"
    } else {
        "--channels"
    };
    render_channels_notice(&state, flag, theme)
}

/// CC `:73-134`: the branch the mount-time reads chose. CC writes these
/// returns inline in the component; they sit in a function here as a test
/// seam. The first branch is the only one the component can reach under
/// test: `isChannelsEnabled()` reads `tengu_harbor`, a frozen-off feature
/// switch with no test override, so the other three are drawn from
/// constructed state.
fn render_channels_notice(
    state: &ChannelsNoticeState,
    flag: &str,
    theme: crate::utils::theme::Theme,
) -> AnyElement<'static> {
    let list = &state.list;
    let (title, dim_lines, unmatched): (String, Vec<String>, &[Unmatched]) = if state.disabled {
        (
            format!("{flag} ignored ({list})"),
            vec!["Channels are not currently available".to_string()],
            &[],
        )
    } else if state.no_auth {
        (
            format!("{flag} ignored ({list})"),
            vec![
                "Channels require claude.ai authentication · run /login, then restart".to_string(),
            ],
            &[],
        )
    } else if state.policy_blocked {
        (
            format!("{flag} blocked by org policy ({list})"),
            vec![
                "Inbound messages will be silently dropped".to_string(),
                "Have an administrator set channelsEnabled: true in managed settings to enable"
                    .to_string(),
            ],
            &state.unmatched,
        )
    } else {
        // "Listening for" not "active" — at this point we only know the
        // allowlist was set.
        (
            format!("Listening for channel messages from: {list}"),
            vec![format!(
                "Experimental · inbound messages will be pushed into this session, this carries prompt injection risks. Restart Claude Code without {flag} to disable."
            )],
            &state.unmatched,
        )
    };

    element! {
        View(padding_left: 2u32, flex_direction: FlexDirection::Column) {
            Text(content: title, color: theme.error, wrap: TextWrap::Wrap)
            #(dim_lines.into_iter().map(|line| element! {
                Text(content: line, color: theme.inactive, wrap: TextWrap::Wrap)
            }))
            #(unmatched.iter().map(|unmatched| element! {
                Text(
                    key: format!("{}:{}", format_entry(&unmatched.entry), unmatched.why),
                    content: format!("{} · {}", format_entry(&unmatched.entry), unmatched.why),
                    color: theme.warning,
                    wrap: TextWrap::Wrap,
                )
            }))
        }
    }
    .into_any()
}

/// Maps to: CC `:137-141` `formatEntry`.
fn format_entry(entry: &ChannelEntry) -> String {
    match entry {
        ChannelEntry::Plugin {
            name, marketplace, ..
        } => format!("plugin:{name}@{marketplace}"),
        ChannelEntry::Server { name, .. } => format!("server:{name}"),
    }
}

/// Maps to: CC `:145-208` `findUnmatched`.
fn find_unmatched(
    entries: &[ChannelEntry],
    allowlist: &EffectiveChannelAllowlist,
) -> Vec<Unmatched> {
    // Server-kind: one set from all scopes up front.
    let mut configured = HashSet::new();
    for scope in [
        ConfigScope::Enterprise,
        ConfigScope::User,
        ConfigScope::Project,
        ConfigScope::Local,
    ] {
        configured.extend(
            crate::services::mcp::config::get_mcp_configs_by_scope(scope)
                .servers
                .into_keys(),
        );
    }

    // Plugin-kind installed check: installed_plugins.json keys are
    // `name@marketplace`.
    let installed = crate::utils::plugins::installed_plugins_manager::load_installed_plugins_v2();
    let installed_plugin_ids: HashSet<String> = installed.lock().unwrap()["plugins"]
        .as_object()
        .expect("canonical V2 plugins record")
        .keys()
        .cloned()
        .collect();

    // Independent ifs — a plugin entry that's both uninstalled AND unlisted
    // shows two lines. Server kind checks config + dev flag.
    let mut out = Vec::new();
    for entry in entries {
        match entry {
            ChannelEntry::Server { name, dev } => {
                if !configured.contains(name) {
                    out.push(Unmatched {
                        entry: entry.clone(),
                        why: "no MCP server configured with that name".to_string(),
                    });
                }
                if !dev {
                    out.push(Unmatched {
                        entry: entry.clone(),
                        why: "server: entries need --dangerously-load-development-channels"
                            .to_string(),
                    });
                }
            }
            ChannelEntry::Plugin {
                name,
                marketplace,
                dev,
            } => {
                if !installed_plugin_ids.contains(&format!("{name}@{marketplace}")) {
                    out.push(Unmatched {
                        entry: entry.clone(),
                        why: "plugin not installed".to_string(),
                    });
                }
                if !dev
                    && !allowlist.entries.iter().any(|allowed| {
                        allowed.plugin == *name && allowed.marketplace == *marketplace
                    })
                {
                    out.push(Unmatched {
                        entry: entry.clone(),
                        why: match allowlist.source {
                            ChannelAllowlistSource::Org => {
                                "not on your org's approved channels list"
                            }
                            ChannelAllowlistSource::Ledger => {
                                "not on the approved channels allowlist"
                            }
                        }
                        .to_string(),
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::mcp::channel_allowlist::ChannelAllowlistEntry;
    use crate::utils::test_env::{
        EnvVarGuard, IsolatedModelOptions, TEST_ENV_LOCK, TempProjectDir,
    };
    use crate::utils::theme;

    struct BootstrapChannelsGuard;
    impl Drop for BootstrapChannelsGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::set_allowed_channels(Vec::new());
            crate::bootstrap::state::set_has_dev_channels(false);
        }
    }

    fn render(state: ChannelsNoticeState, flag: &str) -> String {
        let theme = *theme::current();
        element! {
            ContextProvider(value: Context::owned(theme)) {
                View { #(render_channels_notice(&state, flag, theme)) }
            }
        }
        .render(Some(160))
        .to_string()
    }

    #[test]
    fn channels_notice_formats_entries_like_official() {
        assert_eq!(
            format_entry(&ChannelEntry::server("planner", true)),
            "server:planner"
        );
        assert_eq!(
            format_entry(&ChannelEntry::plugin("mailbox", "anthropic", false)),
            "plugin:mailbox@anthropic"
        );
    }

    /// CC `:145-208`: independent checks — a server not configured in any
    /// scope and not passed as a dev channel gets two lines, an uninstalled
    /// and unlisted plugin two more. A server configured in any of the four
    /// scopes is not reported: enterprise (`managed-mcp.json`), user (the
    /// global config's `mcpServers`), local (the project's entry in the
    /// global config) and project (`.mcp.json`).
    #[test]
    fn channels_notice_find_unmatched_matches_official_independent_checks() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = TempProjectDir::with_files(&[(
            ".mcp.json",
            r#"{"mcpServers": {"planner": {"command": "echo"}}}"#,
        )]);
        let home = IsolatedModelOptions::new(serde_json::json!({}));
        let managed = home.config_dir().join("managed");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(
            managed.join("managed-mcp.json"),
            r#"{"mcpServers": {"corp": {"command": "echo"}}}"#,
        )
        .unwrap();
        let mut global = crate::utils::config::GlobalConfig {
            mcp_servers: Some(serde_json::json!({"mailer": {"command": "echo"}})),
            ..Default::default()
        };
        global.projects.insert(
            crate::utils::config::get_project_path_for_config(),
            crate::utils::config::ProjectConfig {
                mcp_servers: Some(serde_json::json!({"notes": {"command": "echo"}})),
                ..Default::default()
            },
        );
        crate::utils::config::set_test_global_config(Some(global));
        let entries = vec![
            ChannelEntry::server("missing", false),
            ChannelEntry::server("corp", true),
            ChannelEntry::server("mailer", true),
            ChannelEntry::server("notes", true),
            ChannelEntry::server("planner", true),
            ChannelEntry::plugin("todo", "market", false),
        ];
        let org = EffectiveChannelAllowlist {
            entries: vec![ChannelAllowlistEntry {
                plugin: "other".to_string(),
                marketplace: "market".to_string(),
            }],
            source: ChannelAllowlistSource::Org,
        };
        let whys = find_unmatched(&entries, &org)
            .into_iter()
            .map(|unmatched| format!("{} · {}", format_entry(&unmatched.entry), unmatched.why))
            .collect::<Vec<_>>();
        assert_eq!(
            whys,
            vec![
                "server:missing · no MCP server configured with that name",
                "server:missing · server: entries need --dangerously-load-development-channels",
                "plugin:todo@market · plugin not installed",
                "plugin:todo@market · not on your org's approved channels list",
            ]
        );
    }

    /// CC `:33-60`: no channels, nothing read; with channels, the list, the
    /// gate (`tengu_harbor`, frozen off here), the token's `accessToken`
    /// and the unmatched entries.
    #[test]
    fn channels_notice_reads_its_state_at_mount_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = TempProjectDir::with_files(&[]);
        let _channels = BootstrapChannelsGuard;
        assert_eq!(read_channels_notice_state(), ChannelsNoticeState::default());

        // The OAuth token is this test's, not whatever the ambient config
        // home holds.
        let _oauth = EnvVarGuard::set("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-channels-notice");
        crate::bootstrap::state::set_allowed_channels(vec![
            ChannelEntry::server("planner", true),
            ChannelEntry::plugin("mailbox", "anthropic", true),
        ]);
        let state = read_channels_notice_state();
        assert_eq!(state.list, "server:planner, plugin:mailbox@anthropic");
        assert!(
            state.disabled,
            "source-controlled tengu_harbor default is off"
        );
        assert!(!state.no_auth);
        assert_eq!(
            state
                .unmatched
                .iter()
                .map(|unmatched| unmatched.why.as_str())
                .collect::<Vec<_>>(),
            vec![
                "no MCP server configured with that name",
                "plugin not installed"
            ]
        );
    }

    /// CC `:73-134`: each branch's copy, the branches in CC's order (the
    /// first true flag wins), the unmatched lines only where CC draws them.
    #[test]
    fn channels_notice_render_branches_match_official_copy() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _channels = BootstrapChannelsGuard;
        let channel = ChannelEntry::plugin("mailbox", "anthropic", false);
        let state = ChannelsNoticeState {
            channels: vec![channel.clone()],
            list: format_entry(&channel),
            unmatched: vec![Unmatched {
                entry: channel.clone(),
                why: "plugin not installed".to_string(),
            }],
            ..ChannelsNoticeState::default()
        };

        let active = render(state.clone(), "--channels");
        for line in [
            "Listening for channel messages from: plugin:mailbox@anthropic",
            "Restart Claude Code without --channels to disable.",
            "plugin:mailbox@anthropic · plugin not installed",
        ] {
            assert!(active.contains(line), "{line}\ncanvas=\n{active}");
        }

        let blocked = render(
            ChannelsNoticeState {
                policy_blocked: true,
                ..state.clone()
            },
            "--channels",
        );
        for line in [
            "--channels blocked by org policy (plugin:mailbox@anthropic)",
            "Inbound messages will be silently dropped",
            "Have an administrator set channelsEnabled: true in managed settings to enable",
            "plugin:mailbox@anthropic · plugin not installed",
        ] {
            assert!(blocked.contains(line), "{line}\ncanvas=\n{blocked}");
        }

        let no_auth = render(
            ChannelsNoticeState {
                no_auth: true,
                policy_blocked: true,
                ..state.clone()
            },
            "--channels",
        );
        assert!(
            no_auth.contains("--channels ignored (plugin:mailbox@anthropic)")
                && !no_auth.contains("blocked by org policy"),
            "noAuth is checked before policyBlocked; canvas=\n{no_auth}"
        );
        assert!(
            no_auth
                .contains("Channels require claude.ai authentication · run /login, then restart"),
            "canvas=\n{no_auth}"
        );
        assert!(
            !no_auth.contains("plugin not installed"),
            "canvas=\n{no_auth}"
        );

        let disabled = render(
            ChannelsNoticeState {
                disabled: true,
                no_auth: true,
                policy_blocked: true,
                ..state
            },
            "--channels",
        );
        assert!(
            disabled.contains("--channels ignored (plugin:mailbox@anthropic)"),
            "canvas=\n{disabled}"
        );
        assert!(
            disabled.contains("Channels are not currently available"),
            "disabled is checked first; canvas=\n{disabled}"
        );
        assert!(
            !disabled.contains("plugin not installed"),
            "canvas=\n{disabled}"
        );
    }

    /// CC `:63-71`: the flag names where the entries came from — a
    /// dev-channel session with only dev entries names the dangerous flag,
    /// with mixed entries "Channels". Drawn under the gate's frozen-off
    /// default. CC reads `getHasDevChannels()` as the notice renders, not at
    /// mount; nothing here tells the two apart (each draw mounts afresh), nor
    /// can a session, which sets it during setup before the REPL mounts
    /// (`interactiveHelpers.tsx:331-375`), so it is written as CC's.
    #[test]
    fn channels_notice_names_the_flag_the_entries_came_from() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = TempProjectDir::with_files(&[]);
        let _channels = BootstrapChannelsGuard;
        let draw = || {
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ChannelsNotice
                }
            }
            .render(Some(160))
            .to_string()
        };

        crate::bootstrap::state::set_allowed_channels(vec![ChannelEntry::server("planner", true)]);
        crate::bootstrap::state::set_has_dev_channels(true);
        let text = draw();
        assert!(
            text.contains("--dangerously-load-development-channels ignored (server:planner)"),
            "canvas=\n{text}"
        );

        crate::bootstrap::state::set_allowed_channels(vec![
            ChannelEntry::server("planner", true),
            ChannelEntry::plugin("mailbox", "anthropic", false),
        ]);
        let text = draw();
        assert!(text.contains("Channels ignored ("), "canvas=\n{text}");

        // No channels: CC's `null` (`:61`), which a `gap={1}` column such as
        // LogoHeader's does not space around — its neighbours stay one gap
        // apart, where an empty box would add a second.
        crate::bootstrap::state::set_allowed_channels(Vec::new());
        let column = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(flex_direction: FlexDirection::Column, gap: 1u32) {
                    Text(content: "above")
                    ChannelsNotice
                    Text(content: "below")
                }
            }
        }
        .render(Some(160))
        .to_string();
        assert_eq!(
            column.lines().map(str::trim_end).collect::<Vec<_>>(),
            vec!["above", "", "below"],
            "canvas=\n{column}"
        );
    }
}
