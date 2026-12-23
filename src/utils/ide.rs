//! Maps to: CC `utils/ide.ts`: naming the IDEs, finding the running ones by
//! the lockfiles their extensions leave, and the connected one's client. Not
//! ported: installing the extension (`:590-622`, `:847-1048`, `:1392-1494`)
//! and listing the IDEs that are installed or run without it (`:1051-1177`).

use crate::utils::config::GlobalConfig;
use crate::utils::ide_path_conversion::{WindowsToWslConverter, check_wsl_distro_match};
use crate::utils::process_env::JsTruthy as _;
use crate::utils::string_utils::JsTrim;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Maps to: CC `utils/ide.ts` `IdeType`.
pub type IdeType = String;

/// Maps to: CC `utils/ide.ts` `IDEExtensionInstallationStatus`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IDEExtensionInstallationStatus {
    pub installed: bool,
    pub error: Option<String>,
    pub installed_version: Option<String>,
    pub ide_type: Option<IdeType>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdeKind {
    VSCode,
    JetBrains,
}

fn supported_ide_config(ide: &str) -> Option<(IdeKind, &'static str)> {
    match ide {
        "cursor" => Some((IdeKind::VSCode, "Cursor")),
        "windsurf" => Some((IdeKind::VSCode, "Windsurf")),
        "vscode" => Some((IdeKind::VSCode, "VS Code")),
        "intellij" => Some((IdeKind::JetBrains, "IntelliJ IDEA")),
        "pycharm" => Some((IdeKind::JetBrains, "PyCharm")),
        "webstorm" => Some((IdeKind::JetBrains, "WebStorm")),
        "phpstorm" => Some((IdeKind::JetBrains, "PhpStorm")),
        "rubymine" => Some((IdeKind::JetBrains, "RubyMine")),
        "clion" => Some((IdeKind::JetBrains, "CLion")),
        "goland" => Some((IdeKind::JetBrains, "GoLand")),
        "rider" => Some((IdeKind::JetBrains, "Rider")),
        "datagrip" => Some((IdeKind::JetBrains, "DataGrip")),
        "appcode" => Some((IdeKind::JetBrains, "AppCode")),
        "dataspell" => Some((IdeKind::JetBrains, "DataSpell")),
        "aqua" => Some((IdeKind::JetBrains, "Aqua")),
        "gateway" => Some((IdeKind::JetBrains, "Gateway")),
        "fleet" => Some((IdeKind::JetBrains, "Fleet")),
        "androidstudio" => Some((IdeKind::JetBrains, "Android Studio")),
        _ => None,
    }
}

fn editor_display_name(command: &str) -> Option<&'static str> {
    match command {
        "code" => Some("VS Code"),
        "cursor" => Some("Cursor"),
        "windsurf" => Some("Windsurf"),
        "antigravity" => Some("Antigravity"),
        "vi" | "vim" => Some("Vim"),
        "nano" => Some("nano"),
        "notepad" | "start /wait notepad" => Some("Notepad"),
        "emacs" => Some("Emacs"),
        "subl" => Some("Sublime Text"),
        "atom" => Some("Atom"),
        _ => None,
    }
}

/// lodash `capitalize` (`ide.ts:4`): `upperFirst(string.toLowerCase())`.
fn capitalize(value: &str) -> String {
    let lower = value.to_lowercase();
    let mut chars = lower.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

/// Maps to: CC `utils/ide.ts` `isJetBrainsIde`.
pub fn is_jetbrains_ide(ide: Option<&str>) -> bool {
    ide.and_then(supported_ide_config)
        .map(|(kind, _)| kind == IdeKind::JetBrains)
        .unwrap_or(false)
}

/// Maps to: CC `utils/ide.ts` `isVSCodeIde`.
pub fn is_vscode_ide(ide: Option<&str>) -> bool {
    ide.and_then(supported_ide_config)
        .map(|(kind, _)| kind == IdeKind::VSCode)
        .unwrap_or(false)
}

/// Maps to: CC `utils/ide.ts` `toIDEDisplayName`.
pub fn to_ide_display_name(terminal: Option<&str>) -> String {
    let Some(terminal) = terminal.filter(|value| !value.is_empty()) else {
        return "IDE".to_string();
    };

    if let Some((_, display_name)) = supported_ide_config(terminal) {
        return display_name.to_string();
    }

    let trimmed_lower = terminal.to_lowercase();
    let trimmed_lower = trimmed_lower.js_trim();
    if let Some(display_name) = editor_display_name(trimmed_lower) {
        return display_name.to_string();
    }

    let command = terminal.split(' ').next().unwrap_or_default();
    let command_name = Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command)
        .to_lowercase();

    if !command_name.is_empty() {
        if let Some(display_name) = editor_display_name(&command_name) {
            return display_name.to_string();
        }
        return capitalize(&command_name);
    }

    capitalize(terminal)
}

/// Maps to: CC `utils/ide.ts:275-277` `isSupportedJetBrainsTerminal`. CC
/// reads `envDynamic.terminal` and memoizes; `env.terminal` and no memo here,
/// as in [`is_supported_terminal`].
pub fn is_supported_jetbrains_terminal() -> bool {
    is_jetbrains_ide(crate::utils::env::get().terminal.as_deref())
}

/// Maps to: CC `utils/ide.ts:287-292` `getTerminalIdeType`.
pub fn get_terminal_ide_type() -> Option<String> {
    if !is_supported_terminal() {
        return None;
    }
    crate::utils::env::get().terminal.clone()
}

/// Maps to: CC `utils/ide.ts:271-285` `isSupportedTerminal`: the terminal is a
/// supported VS Code or JetBrains one, or `FORCE_CODE_TERMINAL` is set.
///
/// CC reads the JetBrains half off `envDynamic.terminal`, which is not ported;
/// both halves read `env.terminal` here. The two differ only off macOS when
/// `TERMINAL_EMULATOR=JetBrains-JediTerm` and an earlier `detectTerminal`
/// branch matched first (`CURSOR_TRACE_ID`, `VSCODE_GIT_ASKPASS_MAIN`,
/// `__CFBundleIdentifier`, `VisualStudioVersion`): `envDynamic` then says
/// `pycharm`. CC memoizes the result; it is computed on every call here.
pub fn is_supported_terminal() -> bool {
    use crate::utils::process_env::JsTruthy as _;
    let terminal = crate::utils::env::get().terminal.as_deref();
    is_vscode_ide(terminal)
        || is_jetbrains_ide(terminal)
        || crate::utils::process_env::var("FORCE_CODE_TERMINAL")
            .truthy()
            .is_some()
}

/// Maps to: CC `utils/ide.ts:92-100` `DetectedIDEInfo`. `port` is a JS number:
/// `NaN` for a lockfile not named after one.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedIdeInfo {
    pub name: String,
    pub port: f64,
    pub workspace_folders: Vec<String>,
    pub url: String,
    pub is_valid: bool,
    pub auth_token: Option<String>,
    pub ide_running_in_windows: bool,
}

/// Maps to: CC `utils/ide.ts:82-90` `IdeLockfileInfo`.
struct IdeLockfileInfo {
    workspace_folders: Vec<String>,
    port: f64,
    /// CC reads it as a truth value first, so 0 is none.
    pid: Option<i64>,
    ide_name: Option<String>,
    use_web_socket: bool,
    running_in_windows: bool,
    auth_token: Option<String>,
}

fn log_ide_error(error: impl std::fmt::Display) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
}

/// Maps to: CC `utils/ide.ts:49-56` `isProcessRunning`, its own: a bare
/// `process.kill(pid, 0)`, which unlike `genericProcessUtils`' asks about
/// process 1 too — an IDE's in a container.
fn is_process_running(pid: i64) -> bool {
    use crate::utils::native_installer::pid_lock::is_process_running_platform;
    i32::try_from(pid).is_ok_and(is_process_running_platform)
}

/// Node `path.resolve(path)`.
fn resolve(path: &Path) -> PathBuf {
    use crate::utils::fs_operations::path::SugarPath as _;
    path.try_absolutize()
        .map(|path| path.into_owned())
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Maps to: CC `utils/ide.ts:298-344` `getSortedIdeLockfiles` — the lockfiles
/// the IDEs' extensions leave, newest first. A directory or file that cannot
/// be read is passed over.
async fn get_sorted_ide_lockfiles() -> Vec<PathBuf> {
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let directories = get_ide_lockfiles_paths().await;
    let lockfiles = futures::future::join_all(directories.iter().map(|directory| {
        let fs = fs.clone();
        async move {
            let entries = match fs.readdir(directory).await {
                Ok(entries) => entries,
                Err(error) => {
                    if !crate::utils::errors::is_fs_inaccessible(&error) {
                        log_ide_error(error);
                    }
                    return Vec::new();
                }
            };
            let stats = entries
                .iter()
                .map(|entry| directory.join(entry.file_name()))
                .filter(|path| path.to_string_lossy().ends_with(".lock"))
                .map(|path| {
                    let stat = fs.stat(&path);
                    async move { Some((stat.await.ok()?.mtime().ok()?, path)) }
                });
            futures::future::join_all(stats).await
        }
    }))
    .await;
    let mut lockfiles = lockfiles
        .into_iter()
        .flatten()
        .flatten()
        .collect::<Vec<_>>();
    lockfiles.sort_by(|(left, _), (right, _)| right.cmp(left));
    lockfiles.into_iter().map(|(_, path)| path).collect()
}

/// Maps to: CC `utils/ide.ts:346-393` `readIdeLockfile`: the JSON the
/// extension wrote, or the older list of paths; the port is the file's name.
async fn read_ide_lockfile(path: &Path) -> Option<IdeLockfileInfo> {
    let content = crate::utils::fs_operations::get_fs_implementation()
        .read_file(path, crate::utils::fs_operations::BufferEncoding::Utf8)
        .await;
    let content = match content {
        Ok(content) => content.to_string_lossy(),
        Err(error) => {
            log_ide_error(error);
            return None;
        }
    };
    let filename = path.file_name()?.to_string_lossy();
    let port = crate::utils::string_utils::js_parse_int(&filename.replacen(".lock", "", 1), None);
    // `null` throws at its first property, as text that is not JSON does.
    let parsed = crate::utils::json::parse_json_value(&content)
        .ok()
        .filter(|parsed| !parsed.is_null());
    let Some(parsed) = parsed else {
        return Some(IdeLockfileInfo {
            workspace_folders: content
                .split('\n')
                .map(|line| line.js_trim().to_string())
                .collect(),
            port,
            pid: None,
            ide_name: None,
            use_web_socket: false,
            running_in_windows: false,
            auth_token: None,
        });
    };
    let string = |key: &str| parsed[key].as_str().map(str::to_string);
    Some(IdeLockfileInfo {
        workspace_folders: parsed["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|folder| folder.as_str().map(str::to_string))
            .collect(),
        port,
        pid: parsed["pid"]
            .as_f64()
            .filter(|pid| *pid != 0.0 && pid.fract() == 0.0)
            .map(|pid| pid as i64),
        ide_name: string("ideName"),
        use_web_socket: parsed["transport"] == "ws",
        running_in_windows: parsed["runningInWindows"] == true,
        auth_token: string("authToken"),
    })
}

/// Maps to: CC `utils/ide.ts:402-433` `checkIdeConnection`: whether the port
/// takes a connection within half a second. `Err` is `createConnection`
/// throwing on a port that is none, which CC's `try` does not catch: the
/// promise it is thrown in is returned, not awaited.
async fn check_ide_connection(host: &str, port: f64) -> Result<bool, String> {
    if port.fract() != 0.0 || !(0.0..65536.0).contains(&port) {
        return Err(format!(
            "RangeError [ERR_SOCKET_BAD_PORT]: Port should be >= 0 and < 65536. Received type number ({}).",
            crate::utils::zod::javascript_number_to_string(port)
        ));
    }
    let connection = tokio::net::TcpStream::connect((host, port as u16));
    let connected = tokio::time::timeout(std::time::Duration::from_millis(500), connection).await;
    Ok(matches!(connected, Ok(Ok(_))))
}

/// Maps to: CC `utils/ide.ts:440-453` `getWindowsUserProfile`: Windows'
/// USERPROFILE as WSL sees it, asked of PowerShell when it was not passed on.
async fn get_windows_user_profile() -> Option<String> {
    static PROFILE: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();
    PROFILE
        .get_or_init(|| async {
            let profile = crate::utils::process_env::var("USERPROFILE").truthy();
            if profile.is_some() {
                return profile;
            }
            let result = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$env:USERPROFILE",
                ],
                Default::default(),
            )
            .await;
            let profile = Some(result.stdout.js_trim().to_string()).truthy();
            if result.code == 0 && profile.is_some() {
                return profile;
            }
            crate::utils::debug::log_for_debugging(
                "Unable to get Windows USERPROFILE via PowerShell - IDE detection may be incomplete",
            );
            None
        })
        .await
        .clone()
}

/// Maps to: CC `utils/ide.ts:462-515` `getIdeLockfilesPaths`: the directories
/// the lockfiles may be in, which need not exist. In WSL the Windows users'
/// too.
async fn get_ide_lockfiles_paths() -> Vec<PathBuf> {
    let mut paths = vec![crate::utils::env_utils::get_claude_config_home_dir().join("ide")];
    if crate::utils::platform::get_platform() != crate::utils::platform::Platform::Wsl {
        return paths;
    }
    if let Some(windows_home) = get_windows_user_profile().await {
        let converter =
            WindowsToWslConverter::new(crate::utils::process_env::var("WSL_DISTRO_NAME"));
        let wsl_path = PathBuf::from(converter.to_local_path(&windows_home));
        paths.push(resolve(&wsl_path.join(".claude").join("ide")));
    }
    let users_dir = Path::new("/mnt/c/Users");
    let users = crate::utils::fs_operations::get_fs_implementation()
        .readdir(users_dir)
        .await;
    match users {
        Ok(users) => paths.extend(
            users
                .iter()
                // Windows makes a profile that is elsewhere a junction, which
                // is a link here.
                .filter(|user| {
                    user.file_type()
                        .is_ok_and(|kind| kind.is_dir() || kind.is_symlink())
                })
                .map(|user| user.file_name())
                .filter(|name| {
                    !["Public", "Default", "Default User", "All Users"]
                        .iter()
                        .any(|system| name == system)
                })
                .map(|name| users_dir.join(name).join(".claude").join("ide")),
        ),
        Err(error) if crate::utils::errors::is_fs_inaccessible(&error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "WSL IDE lockfile path detection failed ({}): {error}",
                crate::utils::errors::io_errno_code(&error).unwrap_or("undefined"),
            ));
        }
        Err(error) => log_ide_error(error),
    }
    paths
}

/// Maps to: CC `utils/ide.ts:522-581` `cleanupStaleIdeLockfiles`: removes the
/// lockfiles whose IDE is gone — its process has ended, or it names none and
/// its port does not answer — and those that cannot be read. In WSL a Windows
/// process id says little, so the port has to be silent too.
async fn cleanup_stale_ide_lockfiles() {
    let fs = crate::utils::fs_operations::get_fs_implementation();
    for lockfile in get_sorted_ide_lockfiles().await {
        let is_stale = match read_ide_lockfile(&lockfile).await {
            None => true,
            Some(info) => {
                let is_wsl =
                    crate::utils::platform::get_platform() == crate::utils::platform::Platform::Wsl;
                let host = detect_host_ip(info.running_in_windows, info.port).await;
                match info.pid {
                    Some(pid) if is_process_running(pid) => false,
                    Some(_) if !is_wsl => true,
                    _ => match check_ide_connection(&host, info.port).await {
                        Ok(is_responding) => !is_responding,
                        // It ends the pass, in the outer `catch` (`:578`).
                        Err(error) => {
                            log_ide_error(error);
                            return;
                        }
                    },
                }
            }
        };
        if is_stale
            && crate::utils::env_utils::is_cometix_write_enabled()
            && let Err(error) = fs.unlink(&lockfile).await
        {
            log_ide_error(error);
        }
    }
}

/// CC `currentIDESearch` (`utils/ide.ts:624`).
static CURRENT_IDE_SEARCH: std::sync::Mutex<Option<crate::tool::AbortController>> =
    std::sync::Mutex::new(None);

/// Maps to: CC `utils/ide.ts:626-657` `findAvailableIDE`: looks once a second,
/// for half a minute, until exactly one IDE has this directory open; with more
/// the user has to choose (`/ide`). A new search ends the one before it.
///
/// `getIsScrollDraining` is the fullscreen renderer's.
pub async fn find_available_ide() -> Option<DetectedIdeInfo> {
    const SEARCH: std::time::Duration = std::time::Duration::from_millis(30_000);
    const INTERVAL: std::time::Duration = std::time::Duration::from_millis(1000);
    let search = crate::tool::AbortController::default();
    let previous = CURRENT_IDE_SEARCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace(search.clone());
    if let Some(previous) = previous {
        previous.abort();
    }

    cleanup_stale_ide_lockfiles().await;
    let started = std::time::Instant::now();
    while started.elapsed() < SEARCH && !search.is_aborted() {
        let mut ides = detect_ides(false).await;
        if search.is_aborted() {
            return None;
        }
        if ides.len() == 1 {
            return ides.pop();
        }
        let mut signal = search.signal();
        tokio::select! {
            () = tokio::time::sleep(INTERVAL) => {}
            () = signal.aborted() => {}
        }
    }
    None
}

/// Maps to: CC `utils/ide.ts:1288-1348` `initializeIdeIntegration`, returning
/// what its `onIdeDetected` gets. The search runs to its end whoever still
/// waits for it.
///
/// @cometix offset: the extension is not installed into the editor. CC does
/// that by itself in an IDE's terminal (`:1299-1334`), then searches again and
/// shows the onboarding. The JetBrains half only checks that the plugin is
/// there (`:1335-1345`), which is not ported.
pub fn initialize_ide_integration() -> impl Future<Output = Option<DetectedIdeInfo>> + Send {
    const INSTALL_IDE_EXTENSION: bool = false;
    let search = crate::utils::process_runtime::run_to_end(find_available_ide());

    let should_auto_install = crate::utils::config::load_global_config()
        .auto_install_ide_extension
        .unwrap_or(true);
    let skip_auto_install = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL").as_deref(),
    );
    if INSTALL_IDE_EXTENSION && !skip_auto_install && should_auto_install {
        let ide_type = get_terminal_ide_type();
        if is_vscode_ide(ide_type.as_deref()) {
            maybe_install_ide_extension();
        }
    }

    async move { search.await.ok().flatten() }
}

/// CC `maybeInstallIDEExtension` (`utils/ide.ts:590-622`), left out
/// ([`initialize_ide_integration`]).
fn maybe_install_ide_extension() {}

/// Maps to: CC `utils/ide.ts:664-827` `detectIDEs`: the IDEs with a running
/// extension, by their lockfiles. One is valid when this session's directory
/// is in a folder it has open, or its port is `CLAUDE_CODE_SSE_PORT`; the
/// others are left out unless `include_invalid`. In an IDE's own terminal only
/// the IDE that runs it counts.
pub async fn detect_ides(include_invalid: bool) -> Vec<DetectedIdeInfo> {
    use crate::utils::platform::{Platform, get_platform};
    let env_port = crate::utils::process_env::var("CLAUDE_CODE_SSE_PORT")
        .truthy()
        .map(|port| crate::utils::string_utils::js_parse_int(&port, None));
    let cwd = nfc(&crate::bootstrap::state::get_original_cwd().to_string_lossy());
    let lockfiles = get_sorted_ide_lockfiles().await;
    let lockfiles =
        futures::future::join_all(lockfiles.iter().map(|path| read_ide_lockfile(path))).await;

    // `makeAncestorPidLookup`: one walk, when first needed.
    let mut ancestors: Option<std::collections::HashSet<i64>> = None;
    let needs_ancestry_check = get_platform() != Platform::Wsl && is_supported_terminal();
    let skip_valid_check = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_IDE_SKIP_VALID_CHECK").as_deref(),
    );

    let mut detected = Vec::new();
    for info in lockfiles.into_iter().flatten() {
        let port_matches_env = env_port == Some(info.port);
        let is_valid = skip_valid_check
            || port_matches_env
            || info
                .workspace_folders
                .iter()
                .any(|folder| is_in_ide_folder(&cwd, folder, info.running_in_windows));
        if !is_valid && !include_invalid {
            continue;
        }
        if needs_ancestry_check && !port_matches_env {
            let Some(pid) = info.pid.filter(|pid| is_process_running(*pid)) else {
                continue;
            };
            let parent = crate::utils::generic_process_utils::parent_pid();
            if i64::from(parent) != pid {
                let ancestors = match &mut ancestors {
                    Some(ancestors) => ancestors,
                    none => none.insert(
                        crate::utils::generic_process_utils::get_ancestor_pids_async(parent, 10)
                            .await
                            .into_iter()
                            .collect(),
                    ),
                };
                if !ancestors.contains(&pid) {
                    continue;
                }
            }
        }

        let name = info.ide_name.unwrap_or_else(|| {
            if is_supported_terminal() {
                to_ide_display_name(crate::utils::env::get().terminal.as_deref())
            } else {
                "IDE".to_string()
            }
        });
        let host = detect_host_ip(info.running_in_windows, info.port).await;
        let port = crate::utils::zod::javascript_number_to_string(info.port);
        detected.push(DetectedIdeInfo {
            name,
            port: info.port,
            workspace_folders: info.workspace_folders,
            url: if info.use_web_socket {
                format!("ws://{host}:{port}")
            } else {
                format!("http://{host}:{port}/sse")
            },
            is_valid,
            auth_token: info.auth_token,
            ide_running_in_windows: info.running_in_windows,
        });
    }

    // The IDE whose terminal this is, if it can be told from the others.
    if !include_invalid && env_port.is_some_and(|port| port != 0.0 && !port.is_nan()) {
        let is_env_port = |ide: &&DetectedIdeInfo| ide.is_valid && Some(ide.port) == env_port;
        if detected.iter().filter(is_env_port).count() == 1 {
            detected.retain(|ide| is_env_port(&ide));
        }
    }
    detected
}

fn nfc(path: &str) -> String {
    use unicode_normalization::UnicodeNormalization as _;
    path.nfc().collect()
}

/// CC `utils/ide.ts:704-757`: whether `cwd` is in `folder`, one the IDE has
/// open. In WSL a Windows IDE may name it either way, and one of another
/// distro does not count; on Windows the drive letter's case does not.
fn is_in_ide_folder(cwd: &str, folder: &str, ide_running_in_windows: bool) -> bool {
    use crate::utils::platform::{Platform, get_platform};
    if folder.is_empty() {
        return false;
    }
    let is_in = |cwd: &str, folder: &str| {
        cwd == folder
            || cwd
                .strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with(std::path::MAIN_SEPARATOR))
    };
    let resolve = |path: &str| nfc(&resolve(Path::new(path)).to_string_lossy());
    let resolved = resolve(folder);
    match get_platform() {
        Platform::Wsl if ide_running_in_windows => {
            let distro = crate::utils::process_env::var("WSL_DISTRO_NAME").truthy();
            let Some(distro) = distro else {
                return is_in(cwd, &resolved);
            };
            if !check_wsl_distro_match(folder, &distro) {
                return false;
            }
            is_in(cwd, &resolved)
                || is_in(
                    cwd,
                    &resolve(&WindowsToWslConverter::new(Some(distro)).to_local_path(folder)),
                )
        }
        Platform::Windows => {
            let upper_drive = |path: &str| match path.as_bytes() {
                [letter, b':', ..] if letter.is_ascii_alphabetic() => {
                    format!("{}{}", letter.to_ascii_uppercase() as char, &path[1..])
                }
                _ => path.to_string(),
            };
            is_in(&upper_drive(cwd), &upper_drive(&resolved))
        }
        _ => is_in(cwd, &resolved),
    }
}

/// Maps to: CC `utils/ide.ts:1353-1390` `detectHostIP`, memoized as there: the
/// address the extension answers on. For an IDE in Windows and Claude in WSL2
/// that is the default gateway, if the port answers there.
async fn detect_host_ip(is_ide_running_in_windows: bool, port: f64) -> String {
    static HOSTS: std::sync::LazyLock<std::sync::Mutex<HashMap<(bool, u64), String>>> =
        std::sync::LazyLock::new(Default::default);
    let key = (is_ide_running_in_windows, port.to_bits());
    let hosts = || {
        HOSTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let known = hosts().get(&key).cloned();
    if let Some(host) = known {
        return host;
    }
    let host = async {
        let host = crate::utils::process_env::var("CLAUDE_CODE_IDE_HOST_OVERRIDE").truthy();
        if let Some(host) = host {
            return host;
        }
        if is_ide_running_in_windows
            && crate::utils::platform::get_platform() == crate::utils::platform::Platform::Wsl
            && let Some(gateway) = default_gateway_ip().await
            && check_ide_connection(&gateway, port).await == Ok(true)
        {
            return gateway;
        }
        "127.0.0.1".to_string()
    }
    .await;
    hosts().insert(key, host.clone());
    host
}

/// `/default via (\d+\.\d+\.\d+\.\d+)/` in what `ip route show` lists.
async fn default_gateway_ip() -> Option<String> {
    static GATEWAY: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(|| {
        regress::Regex::new(r"default via (\d+\.\d+\.\d+\.\d+)").expect("a valid pattern")
    });
    let routes = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
        "/bin/sh",
        &["-c", "ip route show | grep -i default"],
        Default::default(),
    )
    .await;
    if routes.code != 0 {
        return None;
    }
    let found = GATEWAY.find(&routes.stdout)?;
    Some(routes.stdout[found.group(1)?].to_string())
}

/// Maps to: CC `utils/ide.ts:1188-1196` `getIdeClientName`: an IDE
/// transport's configured `ideName`, else the supported terminal's display
/// name. The terminal is `env.terminal`, standing in for CC's
/// `envDynamic.terminal` as in [`is_supported_terminal`].
pub fn get_ide_client_name(
    ide_client: Option<&crate::services::mcp::types::McpServerConnection>,
) -> Option<String> {
    use crate::services::mcp::types::Transport;
    match ide_client.map(|client| client.config()) {
        Some(config) if matches!(config.transport, Transport::SseIde | Transport::WsIde) => {
            config.ide_name.clone()
        }
        _ => is_supported_terminal()
            .then(|| to_ide_display_name(crate::utils::env::get().terminal.as_deref())),
    }
}

/// Maps to: CC `utils/ide.ts:1179-1186` `getConnectedIdeName`. Without a
/// connected client it is still the terminal's name when that is a supported
/// IDE's, as `getIdeClientName(undefined)` answers.
pub fn get_connected_ide_name(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> Option<String> {
    get_ide_client_name(mcp_clients.iter().find(|client| {
        client
            .as_connected()
            .is_some_and(|client| client.name == "ide")
    }))
}

/// Maps to: CC `utils/ide.ts:838-845` `hasAccessToIDEExtensionDiffFeature`:
/// whether the given MCP clients include a connected one named `ide`.
pub fn has_access_to_ide_extension_diff_feature(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> bool {
    get_connected_ide_client(mcp_clients).is_some()
}

/// Maps to: CC `utils/ide.ts:1251-1264` `getConnectedIdeClient`: the
/// connected record named exactly `ide`.
pub fn get_connected_ide_client(
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) -> Option<&crate::services::mcp::types::ConnectedMcpServer> {
    mcp_clients
        .iter()
        .filter_map(crate::services::mcp::types::McpServerConnection::as_connected)
        .find(|client| client.name == "ide")
}

/// Maps to: CC `utils/ide.ts:829-836` `maybeNotifyIDEConnected`: tells the IDE
/// which process has connected.
pub(crate) async fn maybe_notify_ide_connected(
    client: &crate::services::mcp::client::McpClient,
) -> anyhow::Result<()> {
    let params = serde_json::json!({ "pid": std::process::id() });
    client.notification("ide_connected", params).await
}

/// Maps to: CC `utils/ide.ts:1266-1278` `closeOpenDiffs`: tells the IDE a
/// new prompt was submitted so it closes its diff tabs; a failure is
/// ignored.
pub async fn close_open_diffs(ide_client: &crate::services::mcp::types::ConnectedMcpServer) {
    let _ = crate::services::mcp::client::call_ide_rpc(
        "closeAllDiffTabs",
        serde_json::Map::new(),
        ide_client,
    )
    .await;
}

/// Maps to: CC `components/IdeAutoConnectDialog.tsx`
/// `shouldShowAutoConnectDialog`, with `isSupportedTerminal()` supplied as an
/// already-known input.
pub fn should_show_auto_connect_dialog(config: &GlobalConfig, supported_terminal: bool) -> bool {
    !supported_terminal
        && config.auto_connect_ide != Some(true)
        && config.has_ide_auto_connect_dialog_been_shown != Some(true)
}

/// Maps to: CC `components/IdeAutoConnectDialog.tsx`
/// `shouldShowDisableAutoConnectDialog`, with `isSupportedTerminal()` supplied
/// as an already-known input.
pub fn should_show_disable_auto_connect_dialog(
    config: &GlobalConfig,
    supported_terminal: bool,
) -> bool {
    !supported_terminal && config.auto_connect_ide == Some(true)
}

/// Maps to: CC `components/IdeOnboardingDialog.tsx`
/// `hasIdeOnboardingDialogBeenShown`.
pub fn has_ide_onboarding_dialog_been_shown(config: &GlobalConfig, terminal: Option<&str>) -> bool {
    let terminal = terminal.unwrap_or("unknown");
    config
        .has_ide_onboarding_been_shown
        .as_ref()
        .and_then(|seen: &HashMap<String, bool>| seen.get(terminal))
        == Some(&true)
}

/// Maps to: CC `components/IdeOnboardingDialog.tsx` shortcut selection.
pub fn ide_mention_shortcut(platform: Option<&str>) -> &'static str {
    let platform = platform.unwrap_or(if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    });
    if platform == "darwin" {
        "Cmd+Option+K"
    } else {
        "Ctrl+Alt+K"
    }
}
