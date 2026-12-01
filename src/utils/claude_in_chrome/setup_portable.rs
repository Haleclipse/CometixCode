//! Maps to: CC `utils/claudeInChrome/setupPortable.ts`.
//!
//! The extension check the TUI reaches through `setup.ts`
//! `isChromeExtensionInstalled`: the extension IDs, `ChromiumBrowser`,
//! `BrowserPath` and the directory probe. The file's own browser table,
//! `getAllBrowserDataPathsPortable` and its `isChromeExtensionInstalled` are
//! the VS Code extension's copy (the TUI takes the paths from `common.ts`)
//! and are not ported.

use std::path::PathBuf;

use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::errors::is_fs_inaccessible;

/// Maps to: CC `setupPortable.ts:6` `CHROME_EXTENSION_URL`.
pub const CHROME_EXTENSION_URL: &str = "https://claude.ai/chrome";

/// Maps to: CC `setupPortable.ts:9` `PROD_EXTENSION_ID`.
const PROD_EXTENSION_ID: &str = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
/// Maps to: CC `setupPortable.ts:11` `DEV_EXTENSION_ID`.
const DEV_EXTENSION_ID: &str = "dihbgbndebgnbjfmelmegjepbnkhlgni";
/// Maps to: CC `setupPortable.ts:12` `ANT_EXTENSION_ID`.
const ANT_EXTENSION_ID: &str = "dngcpimnedloihjnnfngkgjoidhnaolf";

/// Maps to: CC `setupPortable.ts:14-18` `getExtensionIds`;
/// `USER_TYPE === 'ant'` is the build's internal capability.
fn get_extension_ids() -> &'static [&'static str] {
    if has_internal_capability(InternalCapability::Tools) {
        &[PROD_EXTENSION_ID, DEV_EXTENSION_ID, ANT_EXTENSION_ID]
    } else {
        &[PROD_EXTENSION_ID]
    }
}

/// Maps to: CC `setupPortable.ts:21-28` `ChromiumBrowser`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromiumBrowser {
    Chrome,
    Brave,
    Arc,
    Chromium,
    Edge,
    Vivaldi,
    Opera,
}

impl ChromiumBrowser {
    /// The CC string id.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Brave => "brave",
            Self::Arc => "arc",
            Self::Chromium => "chromium",
            Self::Edge => "edge",
            Self::Vivaldi => "vivaldi",
            Self::Opera => "opera",
        }
    }
}

/// Maps to: CC `setupPortable.ts:30-33` `BrowserPath`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserPath {
    pub browser: ChromiumBrowser,
    pub path: PathBuf,
}

/// Maps to: CC `setupPortable.ts:35` `Logger`.
pub type Logger<'a> = &'a dyn Fn(&str);

/// Maps to: CC `setupPortable.ts:147-213` `detectExtensionInstallationPortable`,
/// returning CC's `{ isInstalled, browser }` as a pair.
/// A browser directory that cannot be read is skipped when it is
/// inaccessible (`isFsInaccessible`) and an error otherwise, as CC rethrows
/// it; a profile is `Default` or `Profile …`, a directory entry itself (not
/// one a link points to, as a `Dirent` reports it); the extension is there
/// when its directory can be read. CC awaits `readdir`; these reads are
/// synchronous, and a caller on the render path runs them off the render
/// thread (`ClaudeInChromeOnboarding`).
pub fn detect_extension_installation_portable(
    browser_paths: &[BrowserPath],
    log: Option<Logger<'_>>,
) -> std::io::Result<(bool, Option<ChromiumBrowser>)> {
    let log = |message: &str| {
        if let Some(log) = log {
            log(message);
        }
    };
    if browser_paths.is_empty() {
        log("[Claude in Chrome] No browser paths to check");
        return Ok((false, None));
    }

    let extension_ids = get_extension_ids();

    for BrowserPath {
        browser,
        path: browser_base_path,
    } in browser_paths
    {
        // `readdir(…, { withFileTypes: true })`: the listing and each entry's
        // type, any error from them going through `isFsInaccessible`.
        // Node's libuv scandir returns the names sorted (Bun does not);
        // sorted, as under Node, CC's engine.
        let listed: std::io::Result<Vec<(String, bool)>> = std::fs::read_dir(browser_base_path)
            .and_then(|entries| {
                entries
                    .map(|entry| {
                        let entry = entry?;
                        let is_dir = entry.file_type()?.is_dir();
                        Ok((entry.file_name().to_string_lossy().into_owned(), is_dir))
                    })
                    .collect()
            });
        let mut entries = match listed {
            Ok(entries) => entries,
            Err(error) if is_fs_inaccessible(&error) => continue,
            Err(error) => return Err(error),
        };
        entries.sort();
        let profile_dirs = entries
            .into_iter()
            .filter(|(name, is_dir)| *is_dir && (name == "Default" || name.starts_with("Profile ")))
            .map(|(name, _)| name)
            .collect::<Vec<_>>();

        if !profile_dirs.is_empty() {
            log(&format!(
                "[Claude in Chrome] Found {} profiles: {}",
                browser.as_str(),
                profile_dirs.join(", ")
            ));
        }

        for profile in &profile_dirs {
            for extension_id in extension_ids {
                let extension_path = browser_base_path
                    .join(profile)
                    .join("Extensions")
                    .join(extension_id);
                if std::fs::read_dir(&extension_path).is_ok() {
                    log(&format!(
                        "[Claude in Chrome] Extension {extension_id} found in {} {profile}",
                        browser.as_str()
                    ));
                    return Ok((true, Some(*browser)));
                }
            }
        }
    }

    log("[Claude in Chrome] Extension not found in any browser");
    Ok((false, None))
}

/// Maps to: CC `setupPortable.ts:218-224` `isChromeExtensionInstalledPortable`.
pub fn is_chrome_extension_installed_portable(
    browser_paths: &[BrowserPath],
    log: Option<Logger<'_>>,
) -> std::io::Result<bool> {
    Ok(detect_extension_installation_portable(browser_paths, log)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::build_audience;
    use std::sync::Mutex;

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("cometix-chrome-profiles-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn browser(&self, name: &str, browser: ChromiumBrowser) -> BrowserPath {
            BrowserPath {
                browser,
                path: self.0.join(name),
            }
        }

        fn install(&self, browser: &str, profile: &str, extension_id: &str) {
            std::fs::create_dir_all(
                self.0
                    .join(browser)
                    .join(profile)
                    .join("Extensions")
                    .join(extension_id),
            )
            .unwrap();
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn detect(paths: &[BrowserPath]) -> ((bool, Option<ChromiumBrowser>), Vec<String>) {
        let logged = Mutex::new(Vec::new());
        let log = |message: &str| logged.lock().unwrap().push(message.to_string());
        let result = detect_extension_installation_portable(paths, Some(&log)).unwrap();
        (result, logged.into_inner().unwrap())
    }

    /// CC `setupPortable.ts:154-157`.
    #[test]
    fn no_browser_paths_is_not_installed() {
        let (result, logged) = detect(&[]);
        assert_eq!(result, (false, None));
        assert_eq!(logged, vec!["[Claude in Chrome] No browser paths to check"]);
    }

    /// CC `setupPortable.ts:162-212`: browsers in order, a missing or
    /// non-directory base skipped, profiles `Default` and `Profile …`
    /// directories only, the first browser with the extension reported.
    #[test]
    fn the_extension_is_found_in_a_profile_directory_of_the_first_browser_that_has_it() {
        let root = Root::new();
        std::fs::write(root.0.join("not-a-directory"), "").unwrap();
        // Brave: the extension in a directory that is not a profile, and a
        // file named like one.
        root.install("brave", "System Profile", PROD_EXTENSION_ID);
        std::fs::create_dir_all(root.0.join("brave")).unwrap();
        std::fs::write(root.0.join("brave").join("Profile 9"), "").unwrap();
        // Edge: in `Profile 2`; Chromium after it has it too.
        root.install("edge", "Default", "another-extension");
        root.install("edge", "Profile 2", PROD_EXTENSION_ID);
        root.install("chromium", "Default", PROD_EXTENSION_ID);
        let paths = [
            root.browser("missing", ChromiumBrowser::Chrome),
            root.browser("not-a-directory", ChromiumBrowser::Arc),
            root.browser("brave", ChromiumBrowser::Brave),
            root.browser("edge", ChromiumBrowser::Edge),
            root.browser("chromium", ChromiumBrowser::Chromium),
        ];
        let (result, logged) = detect(&paths);
        assert_eq!(result, (true, Some(ChromiumBrowser::Edge)));
        // Sorted, as Node's `readdir` gives them.
        assert!(
            logged.contains(
                &"[Claude in Chrome] Found edge profiles: Default, Profile 2".to_string()
            ),
            "{logged:?}"
        );
        assert_eq!(
            logged.last().map(String::as_str),
            Some(
                "[Claude in Chrome] Extension fcoeoabgfenejglbffodgkkbkcdhcgfn found in edge Profile 2"
            )
        );
        assert!(
            !logged
                .iter()
                .any(|line| line.contains("Found brave profiles")),
            "{logged:?}"
        );

        let (result, logged) = detect(&paths[..3]);
        assert_eq!(result, (false, None));
        assert_eq!(
            logged.last().map(String::as_str),
            Some("[Claude in Chrome] Extension not found in any browser")
        );
    }

    /// CC `setupPortable.ts:14-18`: the dev and internal extensions count
    /// only in an internal build.
    #[test]
    fn dev_and_internal_extension_ids_count_in_an_internal_build_only() {
        for extension_id in [DEV_EXTENSION_ID, ANT_EXTENSION_ID] {
            let root = Root::new();
            root.install("chrome", "Default", extension_id);
            let paths = [root.browser("chrome", ChromiumBrowser::Chrome)];
            assert_eq!(
                detect(&paths).0.0,
                build_audience().is_internal(),
                "{extension_id}"
            );
        }
    }
}
