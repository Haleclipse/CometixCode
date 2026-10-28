//! Local browser/path opener helpers.
//! Maps to: CC `utils/browser.ts`.

use crate::utils::process_env::JsTruthy;
use std::path::Path;
use std::process::{Command, Stdio};

/// Maps to: CC `utils/browser.ts:39-70` `openBrowser`.
///
/// Deviation (L2, user-authorized OAuth safety gate): the only currently
/// ported `openBrowser` call sites launch OAuth authorization URLs. URL,
/// environment, platform, executable, arguments, and stdio are fully prepared
/// before the canonical product gate rejects the final process spawn. `openPath`
/// remains available for unrelated local-path launches.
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
    if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    Ok(command.spawn().is_ok())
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
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_path_uses_direct_process_arguments_without_a_shell() {
        // Compile-time/API-shape guard: callers provide a Path, and the
        // implementation never formats a shell command. Do not launch a GUI
        // application from tests.
        let _signature: fn(&Path) -> std::io::Result<()> = open_path;
    }

    #[tokio::test]
    async fn oauth_browser_preparation_is_source_shaped_and_spawn_is_default_closed() {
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
}
