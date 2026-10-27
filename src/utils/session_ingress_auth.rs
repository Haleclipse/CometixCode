//! Session ingress authentication helpers.
//! Maps to: CC `utils/sessionIngressAuth.ts`.
//!
//! This read-only slice preserves the official lookup order used by MCP auth
//! state and transports: environment variable, legacy file descriptor, then the
//! CCR well-known fallback file. Unlike CC `maybePersistTokenForSubprocesses`,
//! Cometix does not write the token back to disk in this helper.

use crate::bootstrap::state::{get_session_ingress_token, set_session_ingress_token};
use crate::utils::auth_file_descriptor::{
    CCR_SESSION_INGRESS_TOKEN_PATH, read_token_from_well_known_file,
};
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::{JsTrim, js_parse_int};

/// Maps to: CC `sessionIngressAuth.ts:18-86#getTokenFromFileDescriptor`.
fn get_token_from_file_descriptor() -> Option<String> {
    if let Some(cached_token) = get_session_ingress_token() {
        return cached_token;
    }

    // `process.env.CLAUDE_SESSION_INGRESS_TOKEN_FILE ?? CCR_SESSION_INGRESS_TOKEN_PATH`.
    let well_known_path = || {
        crate::utils::process_env::var("CLAUDE_SESSION_INGRESS_TOKEN_FILE")
            .unwrap_or_else(|| CCR_SESSION_INGRESS_TOKEN_PATH.to_string())
    };
    let Some(fd_env) =
        crate::utils::process_env::var("CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR").truthy()
    else {
        let from_file =
            read_token_from_well_known_file(&well_known_path(), "session ingress token");
        set_session_ingress_token(from_file.clone());
        return from_file;
    };

    let fd = js_parse_int(&fd_env, Some(10));
    if fd.is_nan() {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR must be a valid file descriptor number, got: {fd_env}"
            ),
            crate::utils::debug::DebugLogLevel::Error,
        );
        set_session_ingress_token(None);
        return None;
    }
    // `${fd}` formats the Number; an fd no process has names a path whose
    // read fails into the well-known file.
    let fd = crate::utils::zod::javascript_number_to_string(fd);
    let fd_path = if cfg!(any(target_os = "macos", target_os = "freebsd")) {
        format!("/dev/fd/{fd}")
    } else {
        format!("/proc/self/fd/{fd}")
    };
    crate::utils::auth::record_auth_io(crate::utils::auth::AuthIoOperation::TokenFileRead);
    match std::fs::read_to_string(&fd_path) {
        Ok(value) => {
            let token = value.js_trim();
            if token.is_empty() {
                crate::utils::debug::log_for_debugging_with_level(
                    "File descriptor contained empty token",
                    crate::utils::debug::DebugLogLevel::Error,
                );
                set_session_ingress_token(None);
                return None;
            }
            crate::utils::debug::log_for_debugging(&format!(
                "Successfully read token from file descriptor {fd}"
            ));
            set_session_ingress_token(Some(token.to_string()));
            // CC also `maybePersistTokenForSubprocesses(...)`; this module
            // writes nothing back (see the module comment).
            Some(token.to_string())
        }
        Err(error) => {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Failed to read token from file descriptor {fd}: {error}"),
                crate::utils::debug::DebugLogLevel::Error,
            );
            let from_file =
                read_token_from_well_known_file(&well_known_path(), "session ingress token");
            set_session_ingress_token(from_file.clone());
            from_file
        }
    }
}

/// Maps to: CC `sessionIngressAuth.ts:101-110#getSessionIngressAuthToken`.
pub fn get_session_ingress_auth_token() -> Option<String> {
    crate::utils::process_env::var("CLAUDE_CODE_SESSION_ACCESS_TOKEN")
        .truthy()
        .or_else(get_token_from_file_descriptor)
}

/// Maps to: CC `sessionIngressAuth.ts:117-131#getSessionIngressAuthHeaders`.
pub fn get_session_ingress_auth_headers() -> std::collections::BTreeMap<String, String> {
    let Some(token) = get_session_ingress_auth_token() else {
        return std::collections::BTreeMap::new();
    };
    if token.starts_with("sk-ant-sid") {
        let mut headers = std::collections::BTreeMap::from([(
            "Cookie".to_string(),
            format!("sessionKey={token}"),
        )]);
        if let Some(org_uuid) =
            crate::utils::process_env::var("CLAUDE_CODE_ORGANIZATION_UUID").truthy()
        {
            headers.insert("X-Organization-Uuid".to_string(), org_uuid);
        }
        headers
    } else {
        std::collections::BTreeMap::from([("Authorization".to_string(), format!("Bearer {token}"))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// CC `:37-86`: an fd that is NaN caches null with no fallback; one that
    /// cannot be read falls back to the well-known file, which
    /// `CLAUDE_SESSION_INGRESS_TOKEN_FILE` names when set.
    #[test]
    fn token_from_file_descriptor_matches_official_fallbacks() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-session-ingress-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let token_file = root.join("token");
        std::fs::write(&token_file, " file-token\n").unwrap();
        let _token_file = EnvVarGuard::set("CLAUDE_SESSION_INGRESS_TOKEN_FILE", &token_file);
        let read = |fd: Option<&str>| {
            crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
            let _fd = match fd {
                Some(fd) => EnvVarGuard::set("CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR", fd),
                None => EnvVarGuard::unset("CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR"),
            };
            get_token_from_file_descriptor()
        };

        assert_eq!(read(None).as_deref(), Some("file-token"));
        assert_eq!(read(Some("not-a-number")), None);
        assert_eq!(read(Some("99999999999")).as_deref(), Some("file-token"));

        crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_ingress_auth_prefers_env_token_like_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_SESSION_ACCESS_TOKEN", "jwt-token");
        let headers = get_session_ingress_auth_headers();
        assert_eq!(
            headers.get("Authorization").map(String::as_str),
            Some("Bearer jwt-token")
        );
    }

    #[test]
    fn session_ingress_auth_builds_cookie_headers_for_session_keys() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _token = EnvVarGuard::set("CLAUDE_CODE_SESSION_ACCESS_TOKEN", "sk-ant-sid-test");
        let _org = EnvVarGuard::set("CLAUDE_CODE_ORGANIZATION_UUID", "org-123");
        let headers = get_session_ingress_auth_headers();
        assert_eq!(
            headers.get("Cookie").map(String::as_str),
            Some("sessionKey=sk-ant-sid-test")
        );
        assert_eq!(
            headers.get("X-Organization-Uuid").map(String::as_str),
            Some("org-123")
        );
    }
}
