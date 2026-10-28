//! Maps to: CC utils/plugins/parseMarketplaceInput.ts.
use crate::utils::string_utils::JsTrim;
use serde_json::{Value, json};
use std::sync::LazyLock;

// CC's regexes run on the JS engine, where `.` does not match `\r`, U+2028 or
// U+2029 either.
fn source_regex(pattern: &str) -> regress::Regex {
    regress::Regex::new(pattern).expect("source regex")
}
static SSH: LazyLock<regress::Regex> =
    LazyLock::new(|| source_regex(r"^([a-zA-Z0-9._-]+@[^:]+:.+?(?:\.git)?)(#(.+))?$"));
static URL_FRAGMENT: LazyLock<regress::Regex> =
    LazyLock::new(|| source_regex(r"^([^#]+)(#(.+))?$"));
static GITHUB_REPO_PATH: LazyLock<regress::Regex> =
    LazyLock::new(|| source_regex(r"^\/([^/]+\/[^/]+?)(\/|\.git|$)"));
static WINDOWS_DRIVE: LazyLock<regress::Regex> = LazyLock::new(|| source_regex(r"^[a-zA-Z]:[/\\]"));
static SHORTHAND_REF: LazyLock<regress::Regex> =
    LazyLock::new(|| source_regex(r"^([^#@]+)(?:[#@](.+))?$"));

/// Maps to: CC parseMarketplaceInput.ts#parseMarketplaceInput.
/// Option<Value> carries source/schema input, {error:string}, or null separately.
pub async fn parse_marketplace_input(input: &str) -> Option<Value> {
    let trimmed = input.js_trim();
    // `if (sshMatch?.[1])`.
    if let Some((url, git_ref)) = SSH
        .find(trimmed)
        .and_then(|c| Some((c.group(1)?, c.group(3))))
    {
        let mut result = json!({"source":"git","url":&trimmed[url]});
        if let Some(r) = git_ref {
            result["ref"] = trimmed[r].into();
        }
        return Some(result);
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let capture = URL_FRAGMENT.find(trimmed);
        let base = capture
            .as_ref()
            .and_then(|c| c.group(1))
            .map_or(trimmed, |r| &trimmed[r]);
        let git_ref = capture
            .as_ref()
            .and_then(|c| c.group(3))
            .map(|r| &trimmed[r]);
        if base.ends_with(".git") || base.contains("/_git/") {
            let mut result = json!({"source":"git","url":base});
            if let Some(r) = git_ref {
                result["ref"] = r.into();
            }
            return Some(result);
        }
        // `new URL(urlWithoutFragment)`; `url.hostname`, `url.pathname`.
        if let Ok(url) = ada_url::Url::parse(base, None) {
            if matches!(url.hostname(), "github.com" | "www.github.com")
                && GITHUB_REPO_PATH
                    .find(url.pathname())
                    .is_some_and(|c| c.group(1).is_some())
            {
                let mut result = json!({"source":"git","url":format!("{base}.git")});
                if let Some(r) = git_ref {
                    result["ref"] = r.into();
                }
                return Some(result);
            }
        }
        return Some(json!({"source":"url","url":base}));
    }
    let windows = cfg!(windows)
        && (trimmed.starts_with(".\\")
            || trimmed.starts_with("..\\")
            || WINDOWS_DRIVE.find(trimmed).is_some());
    if trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || windows
    {
        // CC `parseMarketplaceInput.ts:106-108` `trimmed.replace(/^~/,
        // homedir())`: the home directory is a string replaceValue.
        let raw = if trimmed.starts_with('~') {
            static LEADING_TILDE: std::sync::LazyLock<regress::Regex> =
                std::sync::LazyLock::new(|| regress::Regex::new("^~").expect("source regex"));
            crate::utils::string_utils::js_regex_replace(
                trimmed,
                &LEADING_TILDE,
                &crate::utils::node_os::homedir().display().to_string(),
            )
        } else {
            trimmed.to_owned()
        };
        let raw = std::path::PathBuf::from(raw);
        let absolute = if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir().unwrap_or_default().join(raw)
        };
        // Native representation of path.resolve: lexical, no realpath or NFC.
        let mut path = std::path::PathBuf::new();
        for c in absolute.components() {
            match c {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    path.pop();
                }
                c => path.push(c.as_os_str()),
            }
        }
        let display = path.to_string_lossy().into_owned();
        let metadata = match crate::utils::fs_operations::get_fs_implementation()
            .stat(&path)
            .await
        {
            Ok(m) => m,
            Err(e) => {
                let message = if e.kind() == std::io::ErrorKind::NotFound {
                    format!("Path does not exist: {display}")
                } else {
                    let code = match e.raw_os_error() {
                        Some(libc::EACCES) => "EACCES".into(),
                        Some(libc::EPERM) => "EPERM".into(),
                        Some(libc::ENOTDIR) => "ENOTDIR".into(),
                        Some(libc::ELOOP) => "ELOOP".into(),
                        _ => e.to_string(),
                    };
                    format!("Cannot access path: {display} ({code})")
                };
                return Some(json!({"error":message}));
            }
        };
        return Some(if metadata.is_file() {
            if display.ends_with(".json") {
                json!({"source":"file","path":display})
            } else {
                json!({"error":format!("File path must point to a .json file (marketplace.json), but got: {display}")})
            }
        } else if metadata.is_dir() {
            json!({"source":"directory","path":display})
        } else {
            json!({"error":format!("Path is neither a file nor a directory: {display}")})
        });
    }
    if trimmed.contains('/') && !trimmed.starts_with('@') {
        if trimmed.contains(':') {
            return None;
        }
        let captures = SHORTHAND_REF.find(trimmed);
        let repo = captures
            .as_ref()
            .and_then(|c| c.group(1))
            .map_or(trimmed, |r| &trimmed[r]);
        let mut result = json!({"source":"github","repo":repo});
        if let Some(r) = captures.as_ref().and_then(|c| c.group(2)) {
            result["ref"] = trimmed[r].into();
        }
        return Some(result);
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn marketplace_inputs_match_official_protocol_and_fragment_precedence() {
        // Source native oracle: plugin-panel-0914/parse-input-oracle.json.
        for (input, expected) in [
            (
                "owner/repo@main",
                json!({"source":"github","repo":"owner/repo","ref":"main"}),
            ),
            (
                "owner/repo#",
                json!({"source":"github","repo":"owner/repo#"}),
            ),
            (
                "https://a/_git/r#dev",
                json!({"source":"git","url":"https://a/_git/r","ref":"dev"}),
            ),
            (
                "https://github.com/o/r/tree/main",
                json!({"source":"git","url":"https://github.com/o/r/tree/main.git"}),
            ),
            (
                "https://a/x.json#r",
                json!({"source":"url","url":"https://a/x.json"}),
            ),
        ] {
            assert_eq!(parse_marketplace_input(input).await, Some(expected));
        }
        assert_eq!(parse_marketplace_input("@scope/pkg").await, None);
        // The SSH and http(s) branches; Node 24 values:
        // `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`. Where
        // CC goes past them, only the later branches may answer, and none of
        // those returns a `git` or `url` source.
        for line in
            include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl").lines()
        {
            let case: Value = serde_json::from_str(line).unwrap();
            let actual = parse_marketplace_input(case["u"].as_str().unwrap()).await;
            match case.get("pm") {
                Some(expected) => assert_eq!(actual.as_ref(), Some(expected), "{line}"),
                None => assert!(
                    !actual.as_ref().is_some_and(|source| matches!(
                        source["source"].as_str(),
                        Some("git" | "url")
                    )),
                    "{actual:?} {line}"
                ),
            }
        }
    }

    /// CC `replace(/^~/, homedir())`: the home directory is a string
    /// replaceValue, so its `$&` becomes the matched `~`.
    #[tokio::test]
    async fn tilde_expands_home_as_official_string_replace_value() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-marketplace-tilde-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let expanded = root.join("h~").join("m");
        std::fs::create_dir_all(&expanded).unwrap();
        let _home = crate::utils::test_env::EnvVarGuard::set("HOME", root.join("h$&"));
        let _profile = crate::utils::test_env::EnvVarGuard::set("USERPROFILE", root.join("h$&"));
        assert_eq!(
            parse_marketplace_input("~/m").await,
            Some(json!({"source":"directory","path": expanded.to_string_lossy()}))
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
