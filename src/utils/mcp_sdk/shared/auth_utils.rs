//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/shared/auth-utils.js`.

/// Maps to: `resourceUrlFromServerUrl` (`:9-13`): the URL without its
/// fragment, which a resource URI must not have (RFC 8707 §2).
pub(crate) fn resource_url_from_server_url(url: &url::Url) -> url::Url {
    let mut resource = url.clone();
    resource.set_fragment(None);
    resource
}

/// Maps to: `checkResourceAllowed` (`:23-43`): the same origin, and the
/// requested path under the configured one, both read as directories so
/// `/api123` is not under `/api`.
pub(crate) fn check_resource_allowed(requested: &url::Url, configured: &url::Url) -> bool {
    // `origin` compares as JS serializes it: two opaque origins are "null".
    if requested.origin().ascii_serialization() != configured.origin().ascii_serialization() {
        return false;
    }
    // Handle cases like requested=/foo and configured=/foo/
    if requested.path().len() < configured.path().len() {
        return false;
    }
    let as_directory = |path: &str| {
        if path.ends_with('/') {
            path.to_string()
        } else {
            format!("{path}/")
        }
    };
    as_directory(requested.path()).starts_with(&as_directory(configured.path()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> url::Url {
        url::Url::parse(value).unwrap()
    }

    #[test]
    fn a_resource_url_drops_the_fragment_only() {
        assert_eq!(
            resource_url_from_server_url(&url("https://a.example/mcp?x=1#frag")).as_str(),
            "https://a.example/mcp?x=1"
        );
    }

    #[test]
    fn a_resource_is_allowed_under_the_configured_path_of_its_origin() {
        let allowed = |requested: &str, configured: &str| {
            check_resource_allowed(&url(requested), &url(configured))
        };
        assert!(allowed(
            "https://a.example/api/users",
            "https://a.example/api"
        ));
        assert!(allowed("https://a.example/api/", "https://a.example/api"));
        assert!(!allowed(
            "https://a.example/api123",
            "https://a.example/api"
        ));
        assert!(!allowed("https://a.example/foo", "https://a.example/foo/"));
        assert!(!allowed("https://b.example/api", "https://a.example/api"));
        assert!(!allowed("http://a.example/api", "https://a.example/api"));
    }
}
