//! Maps to: CC `utils/jetbrains.ts`: whether the Claude Code plugin is
//! installed in a JetBrains IDE. No caller of CC's asks for a `forceRefresh`.

use crate::utils::env::Platform;
use crate::utils::fs_operations::get_fs_implementation;
use crate::utils::process_env::JsTruthy as _;
use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};

const PLUGIN_PREFIX: &str = "claude-code-jetbrains-plugin";

/// CC `ideNameToDirMap` (`:9-25`), the names already in lower case.
fn ide_dir_patterns(ide_name: &str) -> Option<&'static [&'static str]> {
    Some(match ide_name {
        "pycharm" => &["PyCharm"],
        "intellij" => &["IntelliJIdea", "IdeaIC"],
        "webstorm" => &["WebStorm"],
        "phpstorm" => &["PhpStorm"],
        "rubymine" => &["RubyMine"],
        "clion" => &["CLion"],
        "goland" => &["GoLand"],
        "rider" => &["Rider"],
        "datagrip" => &["DataGrip"],
        "appcode" => &["AppCode"],
        "dataspell" => &["DataSpell"],
        "aqua" => &["Aqua"],
        "gateway" => &["Gateway"],
        "fleet" => &["Fleet"],
        "androidstudio" => &["AndroidStudio"],
        _ => return None,
    })
}

/// Maps to: CC `buildCommonPluginDirectoryPaths` (`:29-82`).
fn build_common_plugin_directory_paths(ide_name: &str, patterns: &[&str]) -> Vec<PathBuf> {
    let home_dir = crate::utils::node_os::homedir();
    let is_android_studio = ide_name == "androidstudio";
    let mut directories = Vec::new();
    match crate::utils::env::get().platform {
        Platform::MacOS => {
            let support = home_dir.join("Library").join("Application Support");
            directories.extend([support.join("JetBrains"), support.clone()]);
            if is_android_studio {
                directories.push(support.join("Google"));
            }
        }
        Platform::Windows => {
            let app_data = |name: &str, folder: &str| {
                crate::utils::process_env::var(name)
                    .truthy()
                    .map_or_else(|| home_dir.join("AppData").join(folder), PathBuf::from)
            };
            let roaming = app_data("APPDATA", "Roaming");
            let local = app_data("LOCALAPPDATA", "Local");
            directories.extend([roaming.join("JetBrains"), local.join("JetBrains"), roaming]);
            if is_android_studio {
                directories.push(local.join("Google"));
            }
        }
        Platform::Linux => {
            directories.extend([
                home_dir.join(".config").join("JetBrains"),
                home_dir.join(".local").join("share").join("JetBrains"),
            ]);
            directories.extend(
                patterns
                    .iter()
                    .map(|pattern| home_dir.join(format!(".{pattern}"))),
            );
            if is_android_studio {
                directories.push(home_dir.join(".config").join("Google"));
            }
        }
    }
    directories
}

/// Maps to: CC `detectPluginDirectories` (`:85-132`).
async fn detect_plugin_directories(ide_name: &str) -> Vec<PathBuf> {
    let ide_name = ide_name.to_lowercase();
    let Some(patterns) = ide_dir_patterns(&ide_name) else {
        return Vec::new();
    };
    let fs = get_fs_implementation();
    let mut found = Vec::new();
    for base_dir in build_common_plugin_directory_paths(&ide_name, patterns) {
        // "Ignore errors from stale IDE directories (ENOENT, EACCES, etc.)".
        let Ok(entries) = fs.readdir(&base_dir).await else {
            continue;
        };
        for pattern in patterns {
            for entry in &entries {
                if !entry.name.to_string_lossy().starts_with(pattern) {
                    continue;
                }
                // "Accept symlinks too": a link that is no directory falls out
                // at the `stat`.
                if !entry.kind.is_dir() && !entry.kind.is_symlink() {
                    continue;
                }
                let dir = base_dir.join(&entry.name);
                // "Linux is the only OS to not have a plugins directory".
                let plugin_dir = if crate::utils::env::get().platform == Platform::Linux {
                    dir
                } else {
                    let plugin_dir = dir.join("plugins");
                    if fs.stat(&plugin_dir).await.is_err() {
                        continue;
                    }
                    plugin_dir
                };
                if !found.contains(&plugin_dir) {
                    found.push(plugin_dir);
                }
            }
        }
    }
    found
}

/// Maps to: CC `isJetBrainsPluginInstalled` (`:134-148`).
async fn is_jetbrains_plugin_installed(ide_type: &str) -> bool {
    let fs = get_fs_implementation();
    for dir in detect_plugin_directories(ide_type).await {
        if fs.stat(&dir.join(PLUGIN_PREFIX)).await.is_ok() {
            return true;
        }
    }
    false
}

/// CC `pluginInstalledCache` (`:150`), keyed by `IdeType`.
static PLUGIN_INSTALLED_CACHE: LazyLock<Mutex<HashMap<String, bool>>> =
    LazyLock::new(Mutex::default);

/// A check under way, or its result.
pub type PluginCheck = Shared<BoxFuture<'static, bool>>;

/// CC `pluginInstalledPromiseCache` (`:151`).
static PLUGIN_INSTALLED_PROMISE_CACHE: LazyLock<Mutex<HashMap<String, PluginCheck>>> =
    LazyLock::new(Mutex::default);

/// Maps to: CC `isJetBrainsPluginInstalledCached` (`:171-180`): the first call
/// for an IDE starts the check, which later ones share.
pub fn is_jetbrains_plugin_installed_cached(ide_type: &str) -> PluginCheck {
    PLUGIN_INSTALLED_PROMISE_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(ide_type.to_string())
        .or_insert_with(|| {
            let ide_type = ide_type.to_string();
            let check = crate::utils::process_runtime::run_to_end(async move {
                let is_installed = is_jetbrains_plugin_installed(&ide_type).await;
                PLUGIN_INSTALLED_CACHE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(ide_type, is_installed);
                is_installed
            });
            async move { check.await.unwrap_or(false) }.boxed().shared()
        })
        .clone()
}

/// The check of [`is_jetbrains_plugin_installed_cached`], when one was started.
/// CC has no such reader: its startup notices do not wait for the check.
pub fn started_plugin_check(ide_type: &str) -> Option<PluginCheck> {
    PLUGIN_INSTALLED_PROMISE_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(ide_type)
        .cloned()
}

/// Maps to: CC `isJetBrainsPluginInstalledCachedSync` (`:187-191`): the cached
/// result, `false` while there is none.
pub fn is_jetbrains_plugin_installed_cached_sync(ide_type: &str) -> bool {
    PLUGIN_INSTALLED_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(ide_type)
        .copied()
        .unwrap_or(false)
}
