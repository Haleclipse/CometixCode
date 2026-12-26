//! Shared Claude in Chrome identifiers and the Chromium browser table.
//!
//! Maps to CC `utils/claudeInChrome/common.ts`, the whole file: the MCP
//! server name, the browser table and its per-platform paths, browser
//! detection and launch, the tab registry, and the bridge socket paths.
//!
//! @cometix offset: the bridge socket directory, the Windows pipe and the
//! legacy fallback paths are named `cometix-mcp-browser-bridge-<user>` where
//! CC's are `claude-mcp-browser-bridge-<user>`, so this port's native host
//! and MCP server never answer on, or connect to, CC's bridge.

use std::path::{Path, PathBuf};

use crate::utils::debug::log_for_debugging;
use crate::utils::errors::is_fs_inaccessible;
use crate::utils::fs_operations::native::join_path;
use crate::utils::fs_operations::native_fs_error;
use crate::utils::node_os::{homedir, tmpdir, user_info_username};
use crate::utils::platform::{Platform, get_platform};
use crate::utils::process_env::JsTruthy;
use crate::utils::which::which;

use super::setup_portable::BrowserPath;
pub use super::setup_portable::ChromiumBrowser;

/// Maps to CC `utils/claudeInChrome/common.ts:12`.
pub const CLAUDE_IN_CHROME_MCP_SERVER_NAME: &str = "claude-in-chrome";

/// Maps to CC `common.ts:411-413` `isClaudeInChromeMCPServer`: the name as
/// MCP normalizes it.
pub fn is_claude_in_chrome_mcp_server(name: &str) -> bool {
    crate::services::mcp::normalization::normalize_name_for_mcp(name)
        == CLAUDE_IN_CHROME_MCP_SERVER_NAME
}

/// Maps to CC `common.ts:415`.
const MAX_TRACKED_TABS: usize = 200;

/// Maps to CC `common.ts:416` `trackedTabIds: Set<number>`, keyed by the
/// number's bits with `-0` as `0` (`Set`'s SameValueZero).
static TRACKED_TAB_IDS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<u64>>> =
    std::sync::LazyLock::new(Default::default);

fn tab_id_key(tab_id: f64) -> u64 {
    if tab_id == 0.0 { 0.0f64 } else { tab_id }.to_bits()
}

/// Maps to CC `common.ts:418-423` `trackClaudeInChromeTabId`.
pub fn track_claude_in_chrome_tab_id(tab_id: f64) {
    let key = tab_id_key(tab_id);
    let mut tracked = TRACKED_TAB_IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if tracked.len() >= MAX_TRACKED_TABS && !tracked.contains(&key) {
        tracked.clear();
    }
    tracked.insert(key);
}

/// Maps to CC `common.ts:425-427` `isTrackedClaudeInChromeTabId`. Its
/// reader, `usePromptsFromClaudeInChrome`, is not ported.
pub fn is_tracked_claude_in_chrome_tab_id(tab_id: f64) -> bool {
    TRACKED_TAB_IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&tab_id_key(tab_id))
}

/// Maps to: CC `common.ts:20-37` `BrowserConfig`.
#[derive(Debug)]
pub struct BrowserConfig {
    pub name: &'static str,
    pub macos: BrowserMacosConfig,
    pub linux: BrowserLinuxConfig,
    pub windows: BrowserWindowsConfig,
}

/// CC `BrowserConfig.macos`.
#[derive(Debug)]
pub struct BrowserMacosConfig {
    pub app_name: &'static str,
    pub data_path: &'static [&'static str],
    pub native_messaging_path: &'static [&'static str],
}

/// CC `BrowserConfig.linux`.
#[derive(Debug)]
pub struct BrowserLinuxConfig {
    pub binaries: &'static [&'static str],
    pub data_path: &'static [&'static str],
    pub native_messaging_path: &'static [&'static str],
}

/// CC `BrowserConfig.windows`; `use_roaming` is CC's optional `useRoaming`
/// (Opera uses Roaming instead of Local).
#[derive(Debug)]
pub struct BrowserWindowsConfig {
    pub data_path: &'static [&'static str],
    pub registry_key: &'static str,
    pub use_roaming: bool,
}

/// Maps to: CC `common.ts:39-216` `CHROMIUM_BROWSERS`.
pub static CHROMIUM_BROWSERS: [(ChromiumBrowser, BrowserConfig); 7] = [
    (
        ChromiumBrowser::Chrome,
        BrowserConfig {
            name: "Google Chrome",
            macos: BrowserMacosConfig {
                app_name: "Google Chrome",
                data_path: &["Library", "Application Support", "Google", "Chrome"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "Google",
                    "Chrome",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["google-chrome", "google-chrome-stable"],
                data_path: &[".config", "google-chrome"],
                native_messaging_path: &[".config", "google-chrome", "NativeMessagingHosts"],
            },
            windows: BrowserWindowsConfig {
                data_path: &["Google", "Chrome", "User Data"],
                registry_key: "HKCU\\Software\\Google\\Chrome\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Brave,
        BrowserConfig {
            name: "Brave",
            macos: BrowserMacosConfig {
                app_name: "Brave Browser",
                data_path: &[
                    "Library",
                    "Application Support",
                    "BraveSoftware",
                    "Brave-Browser",
                ],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "BraveSoftware",
                    "Brave-Browser",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["brave-browser", "brave"],
                data_path: &[".config", "BraveSoftware", "Brave-Browser"],
                native_messaging_path: &[
                    ".config",
                    "BraveSoftware",
                    "Brave-Browser",
                    "NativeMessagingHosts",
                ],
            },
            windows: BrowserWindowsConfig {
                data_path: &["BraveSoftware", "Brave-Browser", "User Data"],
                registry_key: "HKCU\\Software\\BraveSoftware\\Brave-Browser\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Arc,
        BrowserConfig {
            name: "Arc",
            macos: BrowserMacosConfig {
                app_name: "Arc",
                data_path: &["Library", "Application Support", "Arc", "User Data"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "Arc",
                    "User Data",
                    "NativeMessagingHosts",
                ],
            },
            // Arc is not available on Linux.
            linux: BrowserLinuxConfig {
                binaries: &[],
                data_path: &[],
                native_messaging_path: &[],
            },
            // Arc Windows is Chromium-based.
            windows: BrowserWindowsConfig {
                data_path: &["Arc", "User Data"],
                registry_key: "HKCU\\Software\\ArcBrowser\\Arc\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Chromium,
        BrowserConfig {
            name: "Chromium",
            macos: BrowserMacosConfig {
                app_name: "Chromium",
                data_path: &["Library", "Application Support", "Chromium"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "Chromium",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["chromium", "chromium-browser"],
                data_path: &[".config", "chromium"],
                native_messaging_path: &[".config", "chromium", "NativeMessagingHosts"],
            },
            windows: BrowserWindowsConfig {
                data_path: &["Chromium", "User Data"],
                registry_key: "HKCU\\Software\\Chromium\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Edge,
        BrowserConfig {
            name: "Microsoft Edge",
            macos: BrowserMacosConfig {
                app_name: "Microsoft Edge",
                data_path: &["Library", "Application Support", "Microsoft Edge"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "Microsoft Edge",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["microsoft-edge", "microsoft-edge-stable"],
                data_path: &[".config", "microsoft-edge"],
                native_messaging_path: &[".config", "microsoft-edge", "NativeMessagingHosts"],
            },
            windows: BrowserWindowsConfig {
                data_path: &["Microsoft", "Edge", "User Data"],
                registry_key: "HKCU\\Software\\Microsoft\\Edge\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Vivaldi,
        BrowserConfig {
            name: "Vivaldi",
            macos: BrowserMacosConfig {
                app_name: "Vivaldi",
                data_path: &["Library", "Application Support", "Vivaldi"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "Vivaldi",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["vivaldi", "vivaldi-stable"],
                data_path: &[".config", "vivaldi"],
                native_messaging_path: &[".config", "vivaldi", "NativeMessagingHosts"],
            },
            windows: BrowserWindowsConfig {
                data_path: &["Vivaldi", "User Data"],
                registry_key: "HKCU\\Software\\Vivaldi\\NativeMessagingHosts",
                use_roaming: false,
            },
        },
    ),
    (
        ChromiumBrowser::Opera,
        BrowserConfig {
            name: "Opera",
            macos: BrowserMacosConfig {
                app_name: "Opera",
                data_path: &["Library", "Application Support", "com.operasoftware.Opera"],
                native_messaging_path: &[
                    "Library",
                    "Application Support",
                    "com.operasoftware.Opera",
                    "NativeMessagingHosts",
                ],
            },
            linux: BrowserLinuxConfig {
                binaries: &["opera"],
                data_path: &[".config", "opera"],
                native_messaging_path: &[".config", "opera", "NativeMessagingHosts"],
            },
            // Opera uses Roaming AppData, not Local.
            windows: BrowserWindowsConfig {
                data_path: &["Opera Software", "Opera Stable"],
                registry_key: "HKCU\\Software\\Opera Software\\Opera Stable\\NativeMessagingHosts",
                use_roaming: true,
            },
        },
    ),
];

/// Maps to: CC `common.ts:219-227` `BROWSER_DETECTION_ORDER` (most common
/// first).
pub const BROWSER_DETECTION_ORDER: [ChromiumBrowser; 7] = [
    ChromiumBrowser::Chrome,
    ChromiumBrowser::Brave,
    ChromiumBrowser::Arc,
    ChromiumBrowser::Edge,
    ChromiumBrowser::Chromium,
    ChromiumBrowser::Vivaldi,
    ChromiumBrowser::Opera,
];

/// `CHROMIUM_BROWSERS[browserId]`: CC's table is a record keyed by browser.
fn chromium_browser_config(browser_id: ChromiumBrowser) -> &'static BrowserConfig {
    let (_, config) = CHROMIUM_BROWSERS
        .iter()
        .find(|(id, _)| *id == browser_id)
        .expect("every detected browser is in CHROMIUM_BROWSERS");
    config
}

/// Maps to: CC `common.ts:232-275` `getAllBrowserDataPaths`: each browser's
/// data directory for this platform (`getPlatform()`, WSL taking Linux's),
/// in detection order; none on another platform.
pub fn get_all_browser_data_paths() -> Vec<BrowserPath> {
    let platform = get_platform();
    let home = homedir();
    let mut paths = Vec::new();

    for browser_id in BROWSER_DETECTION_ORDER {
        let config = chromium_browser_config(browser_id);
        let data_path = match platform {
            Platform::MacOS => config.macos.data_path,
            Platform::Linux | Platform::Wsl => config.linux.data_path,
            Platform::Windows => {
                if !config.windows.data_path.is_empty() {
                    let mut path = home.join("AppData").join(if config.windows.use_roaming {
                        "Roaming"
                    } else {
                        "Local"
                    });
                    path.extend(config.windows.data_path);
                    paths.push(BrowserPath {
                        browser: browser_id,
                        path,
                    });
                }
                continue;
            }
            Platform::Unknown => &[],
        };

        if !data_path.is_empty() {
            let mut path = home.clone();
            path.extend(data_path);
            paths.push(BrowserPath {
                browser: browser_id,
                path,
            });
        }
    }

    paths
}

/// Maps to: CC `common.ts:280-317` `getAllNativeMessagingHostsDirs`: each
/// browser's native messaging hosts directory for this platform, in
/// detection order. None on Windows, which registers the manifest in the
/// registry instead, or on another platform.
pub fn get_all_native_messaging_hosts_dirs() -> Vec<BrowserPath> {
    let platform = get_platform();
    let home = homedir();
    let mut paths = Vec::new();

    for browser_id in BROWSER_DETECTION_ORDER {
        let config = chromium_browser_config(browser_id);

        let native_messaging_path = match platform {
            Platform::MacOS => config.macos.native_messaging_path,
            Platform::Linux | Platform::Wsl => config.linux.native_messaging_path,
            // Windows uses registry, not file paths for native messaging
            // We'll use a common location for the manifest file
            Platform::Windows | Platform::Unknown => &[],
        };
        if !native_messaging_path.is_empty() {
            let mut path = home.clone();
            path.extend(native_messaging_path);
            paths.push(BrowserPath {
                browser: browser_id,
                path,
            });
        }
    }

    paths
}

/// CC `getAllWindowsRegistryKeys`' `{ browser, key }`.
#[derive(Clone, Copy, Debug)]
pub struct WindowsRegistryKey {
    pub browser: ChromiumBrowser,
    pub key: &'static str,
}

/// Maps to: CC `common.ts:322-339` `getAllWindowsRegistryKeys`: each
/// browser's native messaging registry key, in detection order.
pub fn get_all_windows_registry_keys() -> Vec<WindowsRegistryKey> {
    let mut keys = Vec::new();

    for browser_id in BROWSER_DETECTION_ORDER {
        let config = chromium_browser_config(browser_id);
        if !config.windows.registry_key.is_empty() {
            keys.push(WindowsRegistryKey {
                browser: browser_id,
                key: config.windows.registry_key,
            });
        }
    }

    keys
}

/// Maps to: CC `common.ts:345-409` `detectAvailableBrowser`: the first
/// browser, in detection order, that looks installed — its `.app` bundle in
/// `/Applications` (macOS), one of its binaries on `PATH` (Linux, WSL), or
/// its data directory (Windows); `None` when there is none. A `stat` failing
/// for any reason but an inaccessible path rejects, as CC rethrows it.
pub async fn detect_available_browser() -> std::io::Result<Option<ChromiumBrowser>> {
    let platform = get_platform();

    for browser_id in BROWSER_DETECTION_ORDER {
        let config = chromium_browser_config(browser_id);

        match platform {
            Platform::MacOS => {
                // Check if the .app bundle (a directory) exists
                let app_path =
                    PathBuf::from(format!("/Applications/{}.app", config.macos.app_name));
                match tokio::fs::metadata(&app_path).await {
                    Ok(stats) => {
                        if stats.is_dir() {
                            log_for_debugging(&format!(
                                "[Claude in Chrome] Detected browser: {}",
                                config.name
                            ));
                            return Ok(Some(browser_id));
                        }
                    }
                    Err(error) => {
                        if !is_fs_inaccessible(&error) {
                            return Err(native_fs_error(error, "stat", &app_path, None));
                        }
                        // App not found, continue checking
                    }
                }
            }
            Platform::Wsl | Platform::Linux => {
                // Check if any binary exists
                for binary in config.linux.binaries {
                    if which(binary).await.is_some() {
                        log_for_debugging(&format!(
                            "[Claude in Chrome] Detected browser: {}",
                            config.name
                        ));
                        return Ok(Some(browser_id));
                    }
                }
            }
            Platform::Windows => {
                // Check if data path exists (indicates browser is installed)
                let home = homedir();
                if !config.windows.data_path.is_empty() {
                    let mut data_path = home.join("AppData").join(if config.windows.use_roaming {
                        "Roaming"
                    } else {
                        "Local"
                    });
                    data_path.extend(config.windows.data_path);
                    match tokio::fs::metadata(&data_path).await {
                        Ok(stats) => {
                            if stats.is_dir() {
                                log_for_debugging(&format!(
                                    "[Claude in Chrome] Detected browser: {}",
                                    config.name
                                ));
                                return Ok(Some(browser_id));
                            }
                        }
                        Err(error) => {
                            if !is_fs_inaccessible(&error) {
                                return Err(native_fs_error(error, "stat", &data_path, None));
                            }
                            // Browser not found, continue checking
                        }
                    }
                }
            }
            Platform::Unknown => {}
        }
    }

    Ok(None)
}

/// Maps to: CC `common.ts:429-469` `openInChrome`: opens `url` in the first
/// available browser — `open -a <app>` on macOS, `rundll32 url,OpenURL` on
/// Windows, each of the browser's binaries in turn on Linux and WSL — and
/// reports whether the launch exited 0. Rejects when detection does.
///
/// Each launch is CC's `execFileNoThrow`: started at once, with stdin a
/// pipe, a 10-minute timeout and `getCwd()` for its directory. Test builds
/// never launch a browser: after detection they report a failed launch.
pub async fn open_in_chrome(url: &str) -> std::io::Result<bool> {
    let current_platform = get_platform();

    // Detect the best available browser
    let browser = detect_available_browser().await?;

    let Some(browser) = browser else {
        log_for_debugging("[Claude in Chrome] No compatible browser found");
        return Ok(false);
    };

    let config = chromium_browser_config(browser);

    // Every launch fails in a test build.
    if cfg!(test) {
        return Ok(false);
    }

    use crate::utils::exec_file_no_throw::{
        ExecFileWithCwdOptions, exec_file_no_throw_with_cwd_options,
    };
    match current_platform {
        Platform::MacOS => {
            let result = exec_file_no_throw_with_cwd_options(
                "open",
                &["-a", config.macos.app_name, url],
                ExecFileWithCwdOptions {
                    cwd: Some(&crate::utils::cwd::get_cwd()),
                    ..Default::default()
                },
            )
            .await;
            Ok(result.code == 0)
        }
        Platform::Windows => {
            // Use rundll32 to avoid cmd.exe metacharacter issues with URLs containing & | > <
            let result = exec_file_no_throw_with_cwd_options(
                "rundll32",
                &["url,OpenURL", url],
                ExecFileWithCwdOptions {
                    cwd: Some(&crate::utils::cwd::get_cwd()),
                    ..Default::default()
                },
            )
            .await;
            Ok(result.code == 0)
        }
        Platform::Wsl | Platform::Linux => {
            for binary in config.linux.binaries {
                let result = exec_file_no_throw_with_cwd_options(
                    binary,
                    &[url],
                    ExecFileWithCwdOptions {
                        cwd: Some(&crate::utils::cwd::get_cwd()),
                        ..Default::default()
                    },
                )
                .await;
                if result.code == 0 {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Platform::Unknown => Ok(false),
    }
}

/// Maps to: CC `common.ts:474-476` `getSocketDir`: the socket directory
/// (Unix only).
///
/// @cometix offset: named `cometix-` (module docs).
pub fn get_socket_dir() -> String {
    format!("/tmp/cometix-mcp-browser-bridge-{}", get_username())
}

/// Maps to: CC `common.ts:481-486` `getSecureSocketPath`: this process's
/// socket, `<socket dir>/<pid>.sock`, or on Windows (`os.platform()`) the
/// pipe.
pub fn get_secure_socket_path() -> String {
    if cfg!(windows) {
        return format!(r"\\.\pipe\{}", get_socket_name());
    }
    join_path(
        Path::new(&get_socket_dir()),
        Path::new(&format!("{}.sock", std::process::id())),
    )
    .to_string_lossy()
    .into_owned()
}

/// Maps to: CC `common.ts:492-527` `getAllSocketPaths`: every `.sock` in the
/// socket directory (Node's `readdirSync` order, by name), then the legacy
/// paths — the socket name under `os.tmpdir()` and under `/tmp`, each once.
/// On Windows, the pipe alone.
pub fn get_all_socket_paths() -> Vec<String> {
    // Windows uses named pipes, not Unix sockets
    if cfg!(windows) {
        return vec![format!(r"\\.\pipe\{}", get_socket_name())];
    }

    let mut paths = Vec::new();
    let socket_dir = get_socket_dir();

    // Scan for *.sock files in the socket directory
    if let Ok(entries) = std::fs::read_dir(&socket_dir) {
        let mut files: Vec<_> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
            .collect();
        files.sort();
        for file in files {
            let file = file.to_string_lossy();
            if file.ends_with(".sock") {
                paths.push(
                    join_path(Path::new(&socket_dir), Path::new(file.as_ref()))
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    // Directory may not exist yet

    // Legacy fallback paths (@cometix offset: named `cometix-`, module docs)
    let legacy_name = format!("cometix-mcp-browser-bridge-{}", get_username());
    let legacy_tmpdir = join_path(&tmpdir(), Path::new(&legacy_name))
        .to_string_lossy()
        .into_owned();
    let legacy_tmp = format!("/tmp/{legacy_name}");

    if !paths.contains(&legacy_tmpdir) {
        paths.push(legacy_tmpdir.clone());
    }
    if legacy_tmpdir != legacy_tmp && !paths.contains(&legacy_tmp) {
        paths.push(legacy_tmp);
    }

    paths
}

/// Maps to: CC `common.ts:529-532` `getSocketName`.
///
/// @cometix offset: named `cometix-` (module docs).
fn get_socket_name() -> String {
    // NOTE: This must match the one used in the Claude in Chrome MCP
    format!("cometix-mcp-browser-bridge-{}", get_username())
}

/// Maps to: CC `common.ts:534-540` `getUsername`. Bun's `userInfo()` does not
/// throw (`node_os::user_info_username`), so CC's fallback to
/// `USER || USERNAME || 'default'` is never reached.
fn get_username() -> String {
    Some(user_info_username())
        .truthy()
        .unwrap_or_else(|| "default".to_owned())
}
