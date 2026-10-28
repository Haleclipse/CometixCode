//! Maps to CC `tools/WebFetchTool/preapproved.ts`.
//!
//! These hosts are preapproved only for the read-only WebFetch tool. They must
//! not be reused for sandbox/network allow-lists.

pub const PREAPPROVED_HOSTS: &[&str] = &[
    "platform.claude.com",
    "code.claude.com",
    "modelcontextprotocol.io",
    "github.com/anthropics",
    "agentskills.io",
    "docs.python.org",
    "en.cppreference.com",
    "docs.oracle.com",
    "learn.microsoft.com",
    "developer.mozilla.org",
    "go.dev",
    "pkg.go.dev",
    "www.php.net",
    "docs.swift.org",
    "kotlinlang.org",
    "ruby-doc.org",
    "doc.rust-lang.org",
    "www.typescriptlang.org",
    "react.dev",
    "angular.io",
    "vuejs.org",
    "nextjs.org",
    "expressjs.com",
    "nodejs.org",
    "bun.sh",
    "jquery.com",
    "getbootstrap.com",
    "tailwindcss.com",
    "d3js.org",
    "threejs.org",
    "redux.js.org",
    "webpack.js.org",
    "jestjs.io",
    "reactrouter.com",
    "docs.djangoproject.com",
    "flask.palletsprojects.com",
    "fastapi.tiangolo.com",
    "pandas.pydata.org",
    "numpy.org",
    "www.tensorflow.org",
    "pytorch.org",
    "scikit-learn.org",
    "matplotlib.org",
    "requests.readthedocs.io",
    "jupyter.org",
    "laravel.com",
    "symfony.com",
    "wordpress.org",
    "docs.spring.io",
    "hibernate.org",
    "tomcat.apache.org",
    "gradle.org",
    "maven.apache.org",
    "asp.net",
    "dotnet.microsoft.com",
    "nuget.org",
    "blazor.net",
    "reactnative.dev",
    "docs.flutter.dev",
    "developer.apple.com",
    "developer.android.com",
    "keras.io",
    "spark.apache.org",
    "huggingface.co",
    "www.kaggle.com",
    "www.mongodb.com",
    "redis.io",
    "www.postgresql.org",
    "dev.mysql.com",
    "www.sqlite.org",
    "graphql.org",
    "prisma.io",
    "docs.aws.amazon.com",
    "cloud.google.com",
    "kubernetes.io",
    "www.docker.com",
    "www.terraform.io",
    "www.ansible.com",
    "vercel.com/docs",
    "docs.netlify.com",
    "devcenter.heroku.com",
    "cypress.io",
    "selenium.dev",
    "docs.unity.com",
    "docs.unrealengine.com",
    "git-scm.com",
    "nginx.org",
    "httpd.apache.org",
];

/// Maps to CC `isPreapprovedHost(hostname, pathname)` (`preapproved.ts:134-166`).
/// The match is exact, case included: WHATWG lowercases a special URL's host,
/// and a non-special one (`javascript://Docs.Python.Org/`) keeps its case and
/// is not preapproved.
pub fn is_preapproved_host(hostname: &str, pathname: &str) -> bool {
    PREAPPROVED_HOSTS.iter().any(|entry| {
        if let Some((host, path_prefix)) = entry.split_once('/') {
            if hostname != host {
                return false;
            }
            let prefix = format!("/{path_prefix}");
            pathname == prefix || pathname.starts_with(&format!("{prefix}/"))
        } else {
            hostname == *entry
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preapproved_host_matches_hostname_and_path_scoped_entries_like_official() {
        assert!(is_preapproved_host("doc.rust-lang.org", "/book/"));
        assert!(is_preapproved_host("github.com", "/anthropics/claude-code"));
        assert!(is_preapproved_host("github.com", "/anthropics"));
        assert!(!is_preapproved_host(
            "github.com",
            "/anthropics-evil/claude-code"
        ));
        assert!(is_preapproved_host("vercel.com", "/docs/functions"));
        assert!(!is_preapproved_host("vercel.com", "/blog"));
        assert!(!is_preapproved_host("Docs.Python.Org", "/"));
    }
}
