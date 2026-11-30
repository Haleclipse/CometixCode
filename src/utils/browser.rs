//! Local browser/path opener helpers.
//! Maps to: CC `utils/browser.ts`.

use crate::utils::process_env::JsTruthy;
use std::path::Path;
use std::process::{Command, Stdio};

/// Maps to: CC `utils/browser.ts:39-70` `openBrowser`.
///
/// Deviation (L2, user-authorized OAuth safety gate): URL, environment,
/// platform, executable, arguments, and stdio are fully prepared before the
/// canonical product gate is checked before the final process spawn. The
/// gate covers every caller, the OAuth authorization URLs and the plugin
/// homepages (`browse_marketplace.rs`, `discover_plugins.rs`,
/// `manage_plugins.rs`) alike. `openPath` remains available for unrelated
/// local-path launches.
pub async fn open_browser(url: &str) -> anyhow::Result<bool> {
    // `validateUrl` (`:3-18`): `new URL(url)`, then `http:` or `https:` only.
    let Ok(parsed_url) = ada_url::Url::parse(url, None) else {
        return Ok(false);
    };
    if !matches!(parsed_url.protocol(), "http:" | "https:") {
        return Ok(false);
    }

    let browser = crate::utils::process_env::var_os("BROWSER")
        .as_deref()
        .truthy()
        .map(std::ffi::OsStr::to_os_string);
    let mut command = if cfg!(target_os = "windows") {
        if let Some(browser) = browser {
            let mut command = Command::new(browser);
            command.arg(format!("\"{url}\""));
            command
        } else {
            let mut command = Command::new("rundll32");
            command.args(["url,OpenURL", url]);
            command
        }
    } else {
        let executable = browser.unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "open".into()
            } else {
                "xdg-open".into()
            }
        });
        let mut command = Command::new(executable);
        command.arg(url);
        command
    };
    // CC inherits process.env (execFileNoThrow); the carrier is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    #[cfg(test)]
    {
        record_launch_for_test(&command);
        Ok(true)
    }
    // `execFileNoThrow` resolves when the child exits: `code === 0`. A
    // caller that drops this future after the spawn leaves the child to
    // tokio, which reaps it.
    #[cfg(not(test))]
    Ok(tokio::process::Command::from(command)
        .status()
        .await
        .is_ok_and(|status| status.success()))
}

/// What test builds would have launched: they never start a host
/// application (a browser, Finder), as the keychain's `security` calls are not
/// compiled into them either.
#[cfg(test)]
static LAUNCHED_FOR_TEST: std::sync::Mutex<Vec<Vec<std::ffi::OsString>>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn record_launch_for_test(command: &Command) {
    let mut launched = vec![command.get_program().to_os_string()];
    launched.extend(command.get_args().map(std::ffi::OsStr::to_os_string));
    LAUNCHED_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(launched);
    LAUNCH_RECORDED_FOR_TEST.notify_waiters();
}

/// Woken at each launch recorded, for [`first_launch_for_test`].
#[cfg(test)]
static LAUNCH_RECORDED_FOR_TEST: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// The programs and arguments test builds would have launched, in order.
#[cfg(test)]
pub(crate) fn launched_for_test() -> Vec<Vec<std::ffi::OsString>> {
    LAUNCHED_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// The first launch a test build recorded, once there is one.
#[cfg(test)]
pub(crate) async fn first_launch_for_test() -> Vec<std::ffi::OsString> {
    loop {
        // Taken before the check: `notify_waiters` wakes a `Notified` from
        // its creation, so a launch recorded in between is not missed.
        let recorded = LAUNCH_RECORDED_FOR_TEST.notified();
        if let Some(first) = launched_for_test().into_iter().next() {
            return first;
        }
        recorded.await;
    }
}

/// Maps to: CC `utils/browser.ts:24-37` `openPath`.
///
/// This is only invoked after an explicit user selection. It does not wait for
/// the child application and performs no network or shell evaluation.
pub fn open_path(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(path);
        command
    } else if cfg!(target_os = "windows") {
        let mut command = Command::new("explorer");
        command.arg(path);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(path);
        command
    };
    // CC inherits process.env (execFileNoThrow); the carrier is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(test)]
    record_launch_for_test(&command);
    #[cfg(not(test))]
    command.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `openPath` passes the path as a direct argument, with no shell; a test
    /// build records the launch instead of starting a host application.
    #[test]
    fn open_path_uses_direct_process_arguments_without_a_shell() {
        let path = Path::new("/tmp/cometix open path test");
        open_path(path).unwrap();
        let program = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(target_os = "windows") {
            "explorer"
        } else {
            "xdg-open"
        };
        assert_eq!(
            launched_for_test().last(),
            Some(&vec![program.into(), path.as_os_str().to_os_string()])
        );
    }

    #[tokio::test]
    async fn oauth_browser_preparation_is_source_shaped_and_spawn_is_default_closed() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        assert!(!open_browser("file:///tmp/token").await.unwrap());
        assert!(!open_browser("not a URL").await.unwrap());
        let error = open_browser("https://example.com/oauth")
            .await
            .expect_err("OAuth browser process spawn must be default-closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );

        // `validateUrl` (`browser.ts:3-18`); a URL it accepts reaches the
        // closed spawn outlet. Node 24 values:
        // `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`.
        for line in
            include_str!("../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl").lines()
        {
            let case: serde_json::Value = serde_json::from_str(line).unwrap();
            let reached_spawn = open_browser(case["u"].as_str().unwrap()).await.is_err();
            assert_eq!(reached_spawn, case["br"] == true, "{line}");
        }
    }

    /// The outlet reads the switch through its function: set open for this
    /// test's process, the launch goes through — recorded, as a test build
    /// starts no application.
    #[tokio::test]
    async fn an_open_switch_lets_the_browser_launch_through() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(true);
        assert!(open_browser("https://example.com/oauth").await.unwrap());
        let launched = launched_for_test();
        assert!(
            launched
                .last()
                .is_some_and(|args| args.iter().any(|arg| arg == "https://example.com/oauth")),
            "{launched:?}"
        );
    }
}
