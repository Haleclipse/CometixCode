//! Maps to: CC `utils/plugins/loadPluginOutputStyles.ts`: the output styles of
//! enabled plugins, named `plugin:style`.

use crate::constants::output_styles::OutputStyleConfig;
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};
use futures::FutureExt as _;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

type LoadedPaths = Arc<Mutex<HashSet<std::ffi::OsString>>>;

/// Maps to: CC `loadOutputStylesFromDirectory(...)`.
async fn load_output_styles_from_directory(
    output_styles_path: &Path,
    plugin_name: &str,
    loaded_paths: LoadedPaths,
) -> Vec<OutputStyleConfig> {
    let styles = Arc::new(Mutex::new(Vec::new()));
    let found = Arc::clone(&styles);
    let plugin_name = plugin_name.to_string();
    super::walk_plugin_markdown::walk_plugin_markdown(
        output_styles_path,
        move |full_path, _namespace| {
            let found = Arc::clone(&found);
            let plugin_name = plugin_name.clone();
            let loaded_paths = Arc::clone(&loaded_paths);
            async move {
                if let Some(style) =
                    load_output_style_from_file(&full_path, &plugin_name, &loaded_paths).await
                {
                    found.lock().unwrap().push(style);
                }
                Ok(())
            }
        },
        super::walk_plugin_markdown::WalkPluginMarkdownOptions {
            log_label: Some("output-styles".to_string()),
            ..Default::default()
        },
    )
    .await;
    let styles = styles.lock().unwrap().clone();
    styles
}

/// Maps to: CC `loadOutputStyleFromFile(...)`.
async fn load_output_style_from_file(
    file_path: &Path,
    plugin_name: &str,
    loaded_paths: &LoadedPaths,
) -> Option<OutputStyleConfig> {
    use crate::utils::frontmatter_parser::{coerce_description_to_string, parse_frontmatter};
    let fs = crate::utils::fs_operations::get_fs_implementation();
    if crate::utils::fs_operations::is_duplicate_path(
        fs.as_ref(),
        file_path,
        &mut loaded_paths.lock().unwrap(),
    ) {
        return None;
    }
    let content = match fs
        .read_file(file_path, crate::utils::fs_operations::BufferEncoding::Utf8)
        .await
    {
        Ok(content) => content.to_string_lossy(),
        Err(error) => {
            log_for_debugging_with_level(
                &format!(
                    "Failed to load output style from {}: {error}",
                    file_path.display()
                ),
                DebugLogLevel::Error,
            );
            return None;
        }
    };
    let parsed = parse_frontmatter(&content);
    let file_name = file_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_name = file_name.strip_suffix(".md").unwrap_or(&file_name);
    // `(frontmatter.name as string) || fileName`.
    let base_style_name = parsed
        .frontmatter
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(file_name);
    // Namespaced by the plugin, as its commands and agents are.
    let name = format!("{plugin_name}:{base_style_name}");
    let description = coerce_description_to_string(parsed.frontmatter.get("description"))
        .unwrap_or_else(|| {
            crate::utils::markdown_config_loader::extract_description_from_markdown(
                &parsed.content,
                &format!("Output style from {plugin_name} plugin"),
            )
        });
    let force_for_plugin = match parsed.frontmatter.get("force-for-plugin") {
        Some(serde_json::Value::Bool(value)) => Some(*value),
        Some(serde_json::Value::String(value)) if value == "true" => Some(true),
        Some(serde_json::Value::String(value)) if value == "false" => Some(false),
        _ => None,
    };
    Some(OutputStyleConfig {
        name,
        description,
        prompt: crate::utils::string_utils::JsTrim::js_trim(parsed.content.as_str()).to_string(),
        source: "plugin".to_string(),
        keep_coding_instructions: None,
        force_for_plugin,
    })
}

type OutputStylesPromise = futures::future::Shared<
    futures::future::BoxFuture<'static, Result<Arc<Vec<OutputStyleConfig>>, Arc<anyhow::Error>>>,
>;

/// CC's `memoize` of `loadPluginOutputStyles`.
static CACHE: Mutex<Option<OutputStylesPromise>> = Mutex::new(None);

/// Maps to: CC `loadPluginOutputStyles()`, memoized.
pub fn load_plugin_output_styles()
-> impl std::future::Future<Output = anyhow::Result<Arc<Vec<OutputStyleConfig>>>> + Send {
    let promise = CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(|| load().boxed().shared())
        .clone();
    async move { promise.await.map_err(|error| anyhow::anyhow!("{error}")) }
}

async fn load() -> Result<Arc<Vec<OutputStyleConfig>>, Arc<anyhow::Error>> {
    // Only enabled plugins' styles.
    let loaded = super::plugin_loader::load_all_plugins_cache_only()
        .await
        .map_err(Arc::new)?;
    let errors = loaded.errors.snapshot();
    if !errors.is_empty() {
        log_for_debugging(&format!(
            "Plugin loading errors: {}",
            errors
                .iter()
                .map(crate::types::plugin::get_plugin_error_message)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut all_styles = Vec::new();
    for plugin in &loaded.enabled {
        // Each plugin keeps its own set, against duplicates within it.
        let loaded_paths = LoadedPaths::default();
        if let Some(path) = plugin.output_styles_path.as_deref() {
            let styles =
                load_output_styles_from_directory(path, &plugin.name, Arc::clone(&loaded_paths))
                    .await;
            if !styles.is_empty() {
                log_for_debugging(&format!(
                    "Loaded {} output styles from plugin {} default directory",
                    styles.len(),
                    plugin.name
                ));
            }
            all_styles.extend(styles);
        }
        for style_path in &plugin.output_styles_paths {
            let fs = crate::utils::fs_operations::get_fs_implementation();
            let stats = match fs.stat(style_path).await {
                Ok(stats) => stats,
                Err(error) => {
                    log_for_debugging_with_level(
                        &format!(
                            "Failed to load output styles from plugin {} custom path {}: {error}",
                            plugin.name,
                            style_path.display()
                        ),
                        DebugLogLevel::Error,
                    );
                    continue;
                }
            };
            if stats.is_dir() {
                let styles = load_output_styles_from_directory(
                    style_path,
                    &plugin.name,
                    Arc::clone(&loaded_paths),
                )
                .await;
                if !styles.is_empty() {
                    log_for_debugging(&format!(
                        "Loaded {} output styles from plugin {} custom path: {}",
                        styles.len(),
                        plugin.name,
                        style_path.display()
                    ));
                }
                all_styles.extend(styles);
            } else if stats.is_file() && style_path.to_string_lossy().ends_with(".md") {
                if let Some(style) =
                    load_output_style_from_file(style_path, &plugin.name, &loaded_paths).await
                {
                    all_styles.push(style);
                    log_for_debugging(&format!(
                        "Loaded output style from plugin {} custom file: {}",
                        plugin.name,
                        style_path.display()
                    ));
                }
            }
        }
    }
    log_for_debugging(&format!(
        "Total plugin output styles loaded: {}",
        all_styles.len()
    ));
    Ok(Arc::new(all_styles))
}

/// Maps to: CC `clearPluginOutputStyleCache()`.
pub fn clear_plugin_output_style_cache() {
    *CACHE.lock().unwrap() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugin_style_is_namespaced_and_reads_force_for_plugin() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let root =
            std::env::temp_dir().join(format!("cometix-plugin-style-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(
            root.join("terse.md"),
            "---\ndescription: Short answers\nforce-for-plugin: 'true'\n---\n\n  Be terse.  \n",
        )
        .unwrap();
        std::fs::write(
            root.join("nested/plain.md"),
            "---\nname: Plain\n---\n# Plain style\nNo frills.",
        )
        .unwrap();

        let mut styles =
            load_output_styles_from_directory(&root, "kit", LoadedPaths::default()).await;
        styles.sort_by(|a, b| a.name.cmp(&b.name));

        let names: Vec<_> = styles.iter().map(|style| style.name.as_str()).collect();
        assert_eq!(names, ["kit:Plain", "kit:terse"]);
        assert_eq!(styles[1].description, "Short answers");
        assert_eq!(styles[1].prompt, "Be terse.");
        assert_eq!(styles[1].force_for_plugin, Some(true));
        assert_eq!(styles[1].source, "plugin");
        assert_eq!(styles[0].force_for_plugin, None);
        let _ = std::fs::remove_dir_all(root);
    }
}
