//! Maps to: CC `utils/claudeDesktop.ts`.

use crate::utils::platform::{Platform, get_platform};
use indexmap::IndexMap;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn is_supported_platform(platform: Platform) -> bool {
    matches!(platform, Platform::MacOS | Platform::Wsl)
}

/// Maps to: CC `getClaudeDesktopConfigPath` (`:13-96`).
pub fn get_claude_desktop_config_path() -> anyhow::Result<PathBuf> {
    let platform = get_platform();
    if !is_supported_platform(platform) {
        anyhow::bail!(
            "Unsupported platform: {} - Claude Desktop integration only works on macOS and WSL.",
            platform.as_str()
        );
    }
    if platform == Platform::MacOS {
        return Ok(crate::utils::node_os::homedir()
            .join("Library/Application Support/Claude/claude_desktop_config.json"));
    }

    if let Some(windows_home) = crate::utils::process_env::var("USERPROFILE")
        .filter(|home| !home.is_empty())
        .map(|home| home.replace('\\', "/"))
    {
        // `replace(/^[A-Z]:/, '')`.
        let without_drive = match windows_home.as_bytes() {
            [drive, b':', ..] if drive.is_ascii_uppercase() => &windows_home[2..],
            _ => &windows_home,
        };
        let config = PathBuf::from(format!(
            "/mnt/c{without_drive}/AppData/Roaming/Claude/claude_desktop_config.json"
        ));
        if config.exists() {
            return Ok(config);
        }
    }

    if let Ok(users) = std::fs::read_dir("/mnt/c/Users") {
        // Node's `readdir` returns the names sorted.
        let mut names: Vec<_> = users
            .filter_map(Result::ok)
            .map(|user| user.file_name())
            .collect();
        names.sort();
        for name in names {
            if matches!(
                name.to_str(),
                Some("Public" | "Default" | "Default User" | "All Users")
            ) {
                continue;
            }
            let config = Path::new("/mnt/c/Users")
                .join(name)
                .join("AppData/Roaming/Claude/claude_desktop_config.json");
            if config.exists() {
                return Ok(config);
            }
        }
    }

    anyhow::bail!(
        "Could not find Claude Desktop config file in Windows. Make sure Claude Desktop is installed on Windows."
    )
}

/// The stdio servers of the config at `path`, in its key order.
fn read_stdio_servers(path: &Path) -> anyhow::Result<IndexMap<String, Value>> {
    let content = match std::fs::read(path) {
        Ok(content) => String::from_utf8_lossy(&content).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(IndexMap::new()),
        Err(error) => return Err(error.into()),
    };
    let config = crate::utils::json::safe_parse_json(Some(&content), true);
    let entries: Vec<(String, &Value)> = match &config["mcpServers"] {
        Value::Object(servers) => crate::utils::process_env::ecmascript_object_entries(servers)
            .into_iter()
            .map(|(name, server)| (name.to_string(), server))
            .collect(),
        // `Object.entries` of an array is its indexes.
        Value::Array(servers) => servers
            .iter()
            .enumerate()
            .map(|(index, server)| (index.to_string(), server))
            .collect(),
        _ => Vec::new(),
    };
    let schema = crate::services::mcp::types::mcp_stdio_server_config_schema();
    Ok(entries
        .into_iter()
        .filter_map(|(name, server)| {
            let server = crate::utils::zod::safe_parse(schema, server).ok()?;
            Some((name, server))
        })
        .collect())
}

/// Maps to: CC `readClaudeDesktopMcpServers` (`:98-152`): a config that cannot
/// be found or read has no servers.
pub fn read_claude_desktop_mcp_servers() -> anyhow::Result<IndexMap<String, Value>> {
    if !is_supported_platform(get_platform()) {
        anyhow::bail!(
            "Unsupported platform - Claude Desktop integration only works on macOS and WSL."
        );
    }
    Ok(get_claude_desktop_config_path()
        .and_then(|path| read_stdio_servers(&path))
        .unwrap_or_else(|error| {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            IndexMap::new()
        }))
}
