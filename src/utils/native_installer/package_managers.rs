//! Maps to: CC `utils/nativeInstaller/packageManagers.ts` (partial port).
//!
//! Ported: the `PackageManager` union (`:11-20`), the detectors that read the
//! running executable's path — `detectMise` (`:62-72`), `detectAsdf`
//! (`:81-91`), `detectHomebrew` (`:103-122`, which `doctorDiagnostic`'s npm
//! global check also reads) and `detectWinget` (`:133-157`) — and
//! `getPackageManager` (`:302-336`), the source of the
//! `PackageManagerAutoUpdater` child's `packageManager` state (CC
//! `PackageManagerAutoUpdater.tsx:46-50`).
//!
//! Not ported: the detectors that ask a package manager which package owns
//! the executable, after checking `/etc/os-release` (`detectPacman`,
//! `detectApk`, `detectDeb`, `detectRpm`); `getPackageManager` goes on to
//! `unknown` where CC would run them. Nothing reads it while every build is a
//! development build (`utils/doctor_diagnostic.rs`). CC memoizes it because
//! those detectors spawn processes; the ported ones only read a path.

use std::sync::LazyLock;

/// Maps to: CC `packageManagers.ts:11-20` `PackageManager` union.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackageManager {
    Homebrew,
    Winget,
    Pacman,
    Deb,
    Rpm,
    Apk,
    Mise,
    Asdf,
    #[default]
    Unknown,
}

impl PackageManager {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Homebrew => "homebrew",
            Self::Winget => "winget",
            Self::Pacman => "pacman",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Apk => "apk",
            Self::Mise => "mise",
            Self::Asdf => "asdf",
            Self::Unknown => "unknown",
        }
    }
}

/// `process.execPath || process.argv[0] || ''`, the path every detector here
/// reads.
fn exec_path() -> String {
    std::env::current_exe()
        .map(|path| path.display().to_string())
        .ok()
        .filter(|path| !path.is_empty())
        .or_else(|| std::env::args().next().filter(|arg| !arg.is_empty()))
        .unwrap_or_default()
}

/// Maps to: CC `packageManagers.ts:62-72` `detectMise`: whether the running
/// executable is within a mise installs directory
/// (`~/.local/share/mise/installs/<tool>/<version>/`).
pub fn detect_mise() -> bool {
    static MISE_INSTALLS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)[/\\]mise[/\\]installs[/\\]").expect("valid mise pattern")
    });
    let exec_path = exec_path();

    // Check if the executable is within a mise installs directory
    if MISE_INSTALLS.is_match(&exec_path) {
        crate::utils::debug::log_for_debugging(&format!("Detected mise installation: {exec_path}"));
        return true;
    }

    false
}

/// Maps to: CC `packageManagers.ts:81-91` `detectAsdf`: whether the running
/// executable is within an asdf installs directory
/// (`~/.asdf/installs/<tool>/<version>/`).
pub fn detect_asdf() -> bool {
    static ASDF_INSTALLS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)[/\\]\.?asdf[/\\]installs[/\\]").expect("valid asdf pattern")
    });
    let exec_path = exec_path();

    // Check if the executable is within an asdf installs directory
    if ASDF_INSTALLS.is_match(&exec_path) {
        crate::utils::debug::log_for_debugging(&format!("Detected asdf installation: {exec_path}"));
        return true;
    }

    false
}

/// Maps to: CC `packageManagers.ts:103-122` `detectHomebrew`: on macOS and
/// Linux (WSL included), whether the running executable is inside a
/// Homebrew Caskroom directory, which is specific to cask installations.
pub fn detect_homebrew() -> bool {
    use crate::utils::platform::Platform;
    let platform = crate::utils::platform::get_platform();

    // Homebrew is only for macOS and Linux
    if !matches!(platform, Platform::MacOS | Platform::Linux | Platform::Wsl) {
        return false;
    }

    // Get the path of the currently running executable
    let exec_path = exec_path();

    // Check if the executable is within a Homebrew Caskroom directory
    if exec_path.contains("/Caskroom/") {
        crate::utils::debug::log_for_debugging(&format!(
            "Detected Homebrew cask installation: {exec_path}"
        ));
        return true;
    }

    false
}

/// Maps to: CC `packageManagers.ts:133-157` `detectWinget`: on Windows,
/// whether the running executable is in a WinGet packages or links
/// directory.
pub fn detect_winget() -> bool {
    static WINGET_PATTERNS: LazyLock<[regex::Regex; 2]> = LazyLock::new(|| {
        [
            regex::Regex::new(r"(?i)Microsoft[/\\]WinGet[/\\]Packages")
                .expect("valid winget pattern"),
            regex::Regex::new(r"(?i)Microsoft[/\\]WinGet[/\\]Links").expect("valid winget pattern"),
        ]
    });

    // Winget is only for Windows
    if crate::utils::platform::get_platform() != crate::utils::platform::Platform::Windows {
        return false;
    }

    let exec_path = exec_path();

    // Check for WinGet paths (handles both forward and backslashes)
    if WINGET_PATTERNS
        .iter()
        .any(|pattern| pattern.is_match(&exec_path))
    {
        crate::utils::debug::log_for_debugging(&format!(
            "Detected winget installation: {exec_path}"
        ));
        return true;
    }

    false
}

/// Maps to: CC `packageManagers.ts:302-336` `getPackageManager` — detect which
/// package manager installed the binary, `unknown` when none is detected.
/// The detectors CC would run after asdf's are not ported (module docs).
pub async fn get_package_manager() -> PackageManager {
    if detect_homebrew() {
        return PackageManager::Homebrew;
    }

    if detect_winget() {
        return PackageManager::Winget;
    }

    if detect_mise() {
        return PackageManager::Mise;
    }

    if detect_asdf() {
        return PackageManager::Asdf;
    }

    PackageManager::Unknown
}
