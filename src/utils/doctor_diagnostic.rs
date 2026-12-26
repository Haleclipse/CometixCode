//! Maps to: CC `utils/doctorDiagnostic.ts`.
//!
//! Every build of this port is a development build
//! ([`crate::utils::config::INSTALLATION_IS_DEVELOPMENT_BUILD`]): the
//! installation type is `development`, the path the working directory, and
//! the configuration warnings stop after the managed-settings check, as CC's
//! do for a development build. The other installations on the machine are
//! still listed, CC's own among them, with no advice to remove them (CC
//! gives that only to a native installation). The installation detection a
//! published build would need (bundled mode, the package-manager detectors
//! after Homebrew's, the npm prefix of the running binary) is not ported.

use std::path::Path;

/// Maps to CC `InstallationType`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallationType {
    NpmGlobal,
    NpmLocal,
    Native,
    PackageManager,
    Development,
    Unknown,
}

impl InstallationType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NpmGlobal => "npm-global",
            Self::NpmLocal => "npm-local",
            Self::Native => "native",
            Self::PackageManager => "package-manager",
            Self::Development => "development",
            Self::Unknown => "unknown",
        }
    }
}

/// Maps to CC `DiagnosticInfo.multipleInstallations[]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallationRecord {
    pub install_type: String,
    pub path: String,
}

/// Maps to CC `DiagnosticInfo.warnings[]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticWarning {
    pub issue: String,
    pub fix: String,
}

/// Maps to CC `DiagnosticInfo.ripgrepStatus.mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RipgrepMode {
    System,
    Builtin,
    Embedded,
}

impl RipgrepMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Builtin => "builtin",
            Self::Embedded => "embedded",
        }
    }
}

/// Maps to CC `DiagnosticInfo.ripgrepStatus`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RipgrepStatus {
    pub working: bool,
    pub mode: RipgrepMode,
    pub system_path: Option<String>,
}

/// Maps to CC `DiagnosticInfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticInfo {
    pub installation_type: InstallationType,
    pub version: String,
    pub installation_path: String,
    pub invoked_binary: String,
    pub config_install_method: String,
    pub auto_updates: String,
    pub has_update_permissions: Option<bool>,
    pub multiple_installations: Vec<InstallationRecord>,
    pub warnings: Vec<DiagnosticWarning>,
    pub recommendation: Option<String>,
    pub package_manager: Option<String>,
    pub ripgrep_status: RipgrepStatus,
}

/// Maps to CC local `getNormalizedPaths()`. Its reader, the installation
/// detection of a published build, is not ported
/// ([`get_current_installation_type`]).
pub fn get_normalized_paths() -> (String, String) {
    let mut invoked_path = std::env::args().next().unwrap_or_default();
    let mut exec_path = std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| invoked_path.clone());

    if cfg!(target_os = "windows") {
        invoked_path = invoked_path.replace('\\', "/");
        exec_path = exec_path.replace('\\', "/");
    }

    (invoked_path, exec_path)
}

/// Maps to CC `getCurrentInstallationType()` (`doctorDiagnostic.ts:86-148`):
/// `development` for every build of this port (module docs). The detection
/// after that branch, for a published build, is not ported.
pub fn get_current_installation_type() -> InstallationType {
    if crate::utils::config::INSTALLATION_IS_DEVELOPMENT_BUILD {
        return InstallationType::Development;
    }

    InstallationType::Unknown
}

/// Maps to CC local `getInstallationPath()`.
pub fn get_installation_path() -> String {
    if crate::utils::config::INSTALLATION_IS_DEVELOPMENT_BUILD {
        // CC `doctorDiagnostic.ts:151-152`: `return getCwd()`.
        return crate::utils::cwd::get_cwd().display().to_string();
    }

    std::env::current_exe()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

/// Maps to CC `getInvokedBinary()`.
pub fn get_invoked_binary() -> String {
    std::env::args()
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Maps to CC local `detectMultipleInstallations()` (`doctorDiagnostic.ts:205-315`):
/// CC's installations on this machine. The npm global one is found from
/// `npm -g config get prefix`, run in the working directory as
/// `execFileNoThrow` runs it; the test build does not run it (it would read
/// the host's npm). The native binary is `~/.local/bin/claude` on every
/// platform, as CC looks for it (the Windows installer writes `claude.exe`
/// there).
pub fn detect_multiple_installations() -> Vec<InstallationRecord> {
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let mut installations = Vec::new();
    let home = crate::utils::node_os::homedir();

    // Check for local installation
    let local_path = home.join(".claude").join("local");
    if crate::utils::local_installer::local_installation_exists() {
        installations.push(InstallationRecord {
            install_type: "npm-local".to_string(),
            path: local_path.display().to_string(),
        });
    }

    // Check for global npm installation
    let packages_to_check = ["@anthropic-ai/claude-code"];
    let npm_result = if cfg!(test) {
        None
    } else {
        Some(
            crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd(
                "npm",
                &["-g", "config", "get", "prefix"],
                std::time::Duration::from_secs(10 * 60),
                Some(&crate::utils::cwd::get_cwd()),
                true,
            ),
        )
    };
    // execa strips the final newline (`stripFinalNewline`), so output that
    // is only one is empty.
    let npm_stdout = npm_result
        .as_ref()
        .filter(|result| result.code == 0)
        .map(|result| {
            result
                .stdout
                .strip_suffix('\n')
                .map_or(result.stdout.as_str(), |stdout| {
                    stdout.strip_suffix('\r').unwrap_or(stdout)
                })
        });
    if let Some(npm_stdout) = npm_stdout.filter(|stdout| !stdout.is_empty()) {
        let npm_prefix = Path::new(crate::utils::string_utils::JsTrim::js_trim(npm_stdout));
        let is_windows =
            crate::utils::platform::get_platform() == crate::utils::platform::Platform::Windows;

        // First check for active installations via bin/claude. Linux / macOS
        // have prefix/bin/claude and prefix/lib/node_modules; Windows has
        // prefix/claude and prefix/node_modules.
        let global_bin_path = if is_windows {
            npm_prefix.join("claude")
        } else {
            npm_prefix.join("bin").join("claude")
        };

        if fs.stat_sync(&global_bin_path).is_ok() {
            // Check if this is actually a Homebrew cask installation, not
            // npm-global: when npm is installed via Homebrew, both can exist
            // at /opt/homebrew/bin/claude, so the symlink is resolved. Only
            // the Homebrew installation this is running from is skipped; one
            // that cannot be resolved is included.
            let is_current_homebrew_installation =
                crate::utils::fs_operations::native::realpath(&global_bin_path)
                    .is_ok_and(|real_path| real_path.to_string_lossy().contains("/Caskroom/"))
                    && crate::utils::native_installer::package_managers::detect_homebrew();

            if !is_current_homebrew_installation {
                installations.push(InstallationRecord {
                    install_type: "npm-global".to_string(),
                    path: global_bin_path.display().to_string(),
                });
            }
        } else {
            // If no bin/claude exists, check for orphaned packages. The
            // scoped name is joined a segment at a time, so the path takes
            // the platform's separator throughout, as `path.join` gives it.
            for package_name in packages_to_check {
                let node_modules = if is_windows {
                    npm_prefix.join("node_modules")
                } else {
                    npm_prefix.join("lib").join("node_modules")
                };
                let global_package_path = package_name
                    .split('/')
                    .fold(node_modules, |path, segment| path.join(segment));
                if fs.stat_sync(&global_package_path).is_ok() {
                    installations.push(InstallationRecord {
                        install_type: "npm-global-orphan".to_string(),
                        path: global_package_path.display().to_string(),
                    });
                }
            }
        }
    }

    // Check common native installation paths
    let native_bin = home.join(".local").join("bin").join("claude");
    if fs.stat_sync(&native_bin).is_ok() {
        installations.push(InstallationRecord {
            install_type: "native".to_string(),
            path: native_bin.display().to_string(),
        });
    }

    let config = crate::utils::config::load_global_config();
    if config.install_method.as_deref() == Some("native") {
        let native_data = home.join(".local").join("share").join("claude");
        if fs.stat_sync(&native_data).is_ok()
            && !installations
                .iter()
                .any(|installation| installation.install_type == "native")
        {
            installations.push(InstallationRecord {
                install_type: "native".to_string(),
                path: native_data.display().to_string(),
            });
        }
    }

    installations
}

/// Maps to CC local `detectConfigurationIssues(type)` managed-settings and
/// install-method warning branches that are safe to evaluate locally.
pub fn detect_configuration_issues(installation_type: &InstallationType) -> Vec<DiagnosticWarning> {
    let mut warnings = detect_managed_strict_plugin_only_warnings();
    let config = crate::utils::config::load_global_config();
    let install_method = config.install_method.as_deref().unwrap_or("unknown");

    if *installation_type == InstallationType::Development {
        return warnings;
    }

    if *installation_type == InstallationType::Native && !path_contains_local_bin() {
        warnings.push(DiagnosticWarning {
            issue: "Native installation exists but ~/.local/bin is not in your PATH".to_string(),
            fix: "Run: echo 'export PATH=\"$HOME/.local/bin:$PATH\"' >> your shell config file then open a new terminal or source it".to_string(),
        });
    }

    let installation_checks_disabled = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("DISABLE_INSTALLATION_CHECKS").as_deref(),
    );
    if !installation_checks_disabled {
        if *installation_type == InstallationType::NpmLocal && install_method != "local" {
            warnings.push(DiagnosticWarning {
                issue: format!(
                    "Running from local installation but config install method is '{install_method}'"
                ),
                fix: "Consider using native installation: claude install".to_string(),
            });
        }

        if *installation_type == InstallationType::Native && install_method != "native" {
            warnings.push(DiagnosticWarning {
                issue: format!(
                    "Running native installation but config install method is '{install_method}'"
                ),
                fix: "Run claude install to update configuration".to_string(),
            });
        }
    }

    if *installation_type == InstallationType::NpmGlobal
        && crate::utils::local_installer::local_installation_exists()
    {
        warnings.push(DiagnosticWarning {
            issue: "Local installation exists but not being used".to_string(),
            fix: "Consider using native installation: claude install".to_string(),
        });
    }

    warnings
}

/// Maps to CC `detectLinuxGlobPatternWarnings()`.
pub fn detect_linux_glob_pattern_warnings() -> Vec<DiagnosticWarning> {
    if crate::utils::platform::get_platform() != crate::utils::platform::Platform::Linux {
        return Vec::new();
    }

    // The sandbox runtime owns live glob-pattern collection. Keep this boundary
    // explicit so Doctor can append warnings once `SandboxManager` exposes the
    // official `getLinuxGlobPatternWarnings()` state.
    Vec::new()
}

/// Maps to CC `getDoctorDiagnostic()`.
pub fn get_doctor_diagnostic() -> DiagnosticInfo {
    let installation_type = get_current_installation_type();
    let version = crate::constants::product::VERSION.to_string();
    let installation_path = get_installation_path();
    let invoked_binary = get_invoked_binary();
    let multiple_installations = detect_multiple_installations();
    let mut warnings = detect_configuration_issues(&installation_type);
    warnings.extend(detect_linux_glob_pattern_warnings());

    if installation_type == InstallationType::Native {
        let is_windows = cfg!(target_os = "windows");
        for install in multiple_installations.iter().filter(|install| {
            matches!(
                install.install_type.as_str(),
                "npm-global" | "npm-global-orphan" | "npm-local"
            )
        }) {
            match install.install_type.as_str() {
                "npm-global" => warnings.push(DiagnosticWarning {
                    issue: format!("Leftover npm global installation at {}", install.path),
                    fix: "Run: npm -g uninstall @anthropic-ai/claude-code".to_string(),
                }),
                // CC `doctorDiagnostic.ts:549-563`.
                "npm-global-orphan" | "npm-local" => warnings.push(DiagnosticWarning {
                    issue: if install.install_type == "npm-global-orphan" {
                        format!("Orphaned npm global package at {}", install.path)
                    } else {
                        format!("Leftover npm local installation at {}", install.path)
                    },
                    fix: if is_windows {
                        format!("Run: rmdir /s /q \"{}\"", install.path)
                    } else {
                        format!("Run: rm -rf {}", install.path)
                    },
                }),
                _ => {}
            }
        }
    }

    let config = crate::utils::config::load_global_config();
    let config_install_method = config
        .install_method
        .clone()
        .unwrap_or_else(|| "not set".to_string());
    let ripgrep_status = get_ripgrep_status();
    // Get package manager info if running from package manager
    let package_manager = (installation_type == InstallationType::PackageManager).then(|| {
        crate::utils::process_runtime::block_on_from_sync(
            crate::utils::native_installer::package_managers::get_package_manager(),
        )
        .unwrap_or_default()
        .as_str()
        .to_string()
    });

    DiagnosticInfo {
        installation_type,
        version,
        installation_path,
        invoked_binary,
        config_install_method,
        auto_updates: auto_updates_display(),
        has_update_permissions: None,
        multiple_installations,
        warnings,
        recommendation: None,
        package_manager,
        ripgrep_status,
    }
}

fn auto_updates_display() -> String {
    crate::utils::config::get_auto_updater_disabled_reason()
        .map(|reason| {
            format!(
                "disabled ({})",
                crate::utils::config::format_auto_updater_disabled_reason(&reason)
            )
        })
        .unwrap_or_else(|| "enabled".to_string())
}

/// Maps to CC `gatherDiagnosticInfo` ripgrepStatus shaping from
/// `utils/ripgrep.ts#getRipgrepStatus` (`working ?? true`).
fn get_ripgrep_status() -> RipgrepStatus {
    let raw = crate::utils::ripgrep::get_ripgrep_status();
    let mode = match raw.mode {
        crate::utils::ripgrep::RipgrepMode::System => RipgrepMode::System,
        crate::utils::ripgrep::RipgrepMode::Builtin => RipgrepMode::Builtin,
        crate::utils::ripgrep::RipgrepMode::Embedded => RipgrepMode::Embedded,
    };
    RipgrepStatus {
        // CC: `working: ripgrepStatusRaw.working ?? true`
        working: raw.working.unwrap_or(true),
        system_path: if mode == RipgrepMode::System {
            Some(raw.path)
        } else {
            None
        },
        mode,
    }
}

fn detect_managed_strict_plugin_only_warnings() -> Vec<DiagnosticWarning> {
    let managed_settings_path = crate::utils::settings::get_managed_settings_file_path();
    let Ok(raw) = std::fs::read_to_string(&managed_settings_path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(field) = parsed
        .as_object()
        .and_then(|object| object.get("strictPluginOnlyCustomization"))
    else {
        return Vec::new();
    };

    if field.is_boolean() {
        return Vec::new();
    }

    if let Some(items) = field.as_array() {
        let unknown = items
            .iter()
            .filter_map(|item| item.as_str())
            .filter(|item| !crate::utils::settings::types::CUSTOMIZATION_SURFACES.contains(item))
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if unknown.is_empty() {
            return Vec::new();
        }
        return vec![DiagnosticWarning {
            issue: format!(
                "managed-settings.json: strictPluginOnlyCustomization has {} value(s) this client doesn't recognize: {}",
                unknown.len(),
                unknown.join(", ")
            ),
            fix: format!(
                "These are silently ignored (forwards-compat). Known surfaces for this version: {}. Either remove them, or this client is older than the managed-settings intended.",
                crate::utils::settings::types::CUSTOMIZATION_SURFACES.join(", ")
            ),
        }];
    }

    vec![DiagnosticWarning {
        issue: format!(
            "managed-settings.json: strictPluginOnlyCustomization has an invalid value (expected true or an array, got {})",
            json_type_name(field)
        ),
        fix: format!(
            "The field is silently ignored (schema .catch rescues it). Set it to true, or an array of: {}.",
            crate::utils::settings::types::CUSTOMIZATION_SURFACES.join(", ")
        ),
    }]
}

fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "object",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

fn path_contains_local_bin() -> bool {
    let local_bin = crate::utils::node_os::homedir().join(".local").join("bin");
    let Some(path) = crate::utils::process_env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|entry| same_path_text(&entry, &local_bin))
}

fn same_path_text(left: &Path, right: &Path) -> bool {
    normalize_path_text(left) == normalize_path_text(right)
}

fn normalize_path_text(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}
