//! Shared Claude in Chrome identifiers and the Chromium browser table.
//!
//! Maps to CC `utils/claudeInChrome/common.ts`. Ported: the MCP server name,
//! `CHROMIUM_BROWSERS`, `BROWSER_DETECTION_ORDER` and
//! `getAllBrowserDataPaths` (the extension check's paths). The native
//! messaging, registry, browser launch and socket helpers are not.

use crate::utils::node_os::homedir;
use crate::utils::platform::{Platform, get_platform};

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

/// Maps to: CC `common.ts:232-275` `getAllBrowserDataPaths`: each browser's
/// data directory for this platform (`getPlatform()`, WSL taking Linux's),
/// in detection order; none on another platform.
pub fn get_all_browser_data_paths() -> Vec<BrowserPath> {
    let platform = get_platform();
    let home = homedir();
    let mut paths = Vec::new();

    for browser_id in BROWSER_DETECTION_ORDER {
        let (_, config) = CHROMIUM_BROWSERS
            .iter()
            .find(|(id, _)| *id == browser_id)
            .expect("every detected browser is in CHROMIUM_BROWSERS");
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
