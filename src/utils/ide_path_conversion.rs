//! Maps to: CC `utils/idePathConversion.ts` — paths between Claude running in
//! WSL and an IDE running in Windows.

use crate::utils::string_utils::JsTrim;

/// The distro of a WSL UNC path (`\\wsl.localhost\Ubuntu\…`, `\\wsl$\…`), CC's
/// `/^\\\\wsl(?:\.localhost|\$)\\([^\\]+)(.*)$/`.
fn wsl_unc_distro(windows_path: &str) -> Option<&str> {
    let rest = windows_path
        .strip_prefix(r"\\wsl.localhost\")
        .or_else(|| windows_path.strip_prefix(r"\\wsl$\"))?;
    let distro = rest.split('\\').next().unwrap_or_default();
    (!distro.is_empty()).then_some(distro)
}

/// `execFileSync('wslpath', [flag, path])`, `None` where that throws. Its
/// messages on stderr are dropped.
fn wslpath(flag: &str, path: &str) -> Option<String> {
    let mut command = std::process::Command::new("wslpath");
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    let output = command
        .args([flag, path])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(
        String::from_utf8_lossy(&output.stdout)
            .js_trim()
            .to_string(),
    )
}

/// Maps to: CC `utils/idePathConversion.ts:26-83` `WindowsToWSLConverter`.
pub struct WindowsToWslConverter {
    wsl_distro_name: Option<String>,
}

impl WindowsToWslConverter {
    pub fn new(wsl_distro_name: Option<String>) -> Self {
        Self { wsl_distro_name }
    }

    /// Maps to: CC `:29-60` `toLocalPath`: the IDE's path as this WSL sees it.
    /// A path of another distro is left alone; without `wslpath` a drive
    /// becomes `/mnt/<letter>`.
    pub fn to_local_path(&self, windows_path: &str) -> String {
        if windows_path.is_empty() {
            return String::new();
        }
        if let Some(name) = self
            .wsl_distro_name
            .as_deref()
            .filter(|name| !name.is_empty())
            && wsl_unc_distro(windows_path).is_some_and(|distro| distro != name)
        {
            return windows_path.to_string();
        }
        wslpath("-u", windows_path).unwrap_or_else(|| {
            let path = windows_path.replace('\\', "/");
            match path.as_bytes() {
                [letter, b':', ..] if letter.is_ascii_alphabetic() => {
                    format!("/mnt/{}{}", letter.to_ascii_lowercase() as char, &path[2..])
                }
                _ => path,
            }
        })
    }

    /// Maps to: CC `:62-82` `toIDEPath`: a path of this WSL as the IDE sees
    /// it, or as it was without `wslpath`.
    pub fn to_ide_path(&self, wsl_path: &str) -> String {
        if wsl_path.is_empty() {
            return String::new();
        }
        wslpath("-w", wsl_path).unwrap_or_else(|| wsl_path.to_string())
    }
}

/// Maps to: CC `utils/idePathConversion.ts:88-100` `checkWSLDistroMatch`:
/// whether a WSL UNC path is of this distro. Any other path has none to
/// mismatch.
pub fn check_wsl_distro_match(windows_path: &str, wsl_distro_name: &str) -> bool {
    wsl_unc_distro(windows_path).is_none_or(|distro| distro == wsl_distro_name)
}
