//! Maps to: CC `utils/attribution.ts`.
//!
//! Commit/PR attribution text generation. This file owns `getAttributionTexts`
//! (`attribution.ts`:52-98). Not yet ported from the same CC file:
//! `countUserPromptsInMessages`, `getEnhancedPRAttribution` and the transcript
//! stats pipeline (:100-393) — they depend on the transcript reader and
//! `calculateCommitAttribution`, which are follow-ups in
//! `utils/commit_attribution.rs`.

/// Maps to: CC `AttributionTexts`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttributionTexts {
    pub commit: String,
    pub pr: String,
}

/// Maps to: CC `getAttributionTexts()` (`utils/attribution.ts`:52).
///
/// CC branch not reachable in this build, kept as a documented seam:
/// `USER_TYPE === 'ant' && isUndercover()` → empty texts. `utils/undercover.ts`
/// is internal-only and unported; external builds never take this branch.
pub fn get_attribution_texts() -> AttributionTexts {
    // `:56-67`: a remote session attributes to its session URL, or to nothing.
    if crate::bootstrap::state::get_client_type() == "remote" {
        use crate::utils::process_env::JsTruthy;
        if let Some(remote_session_id) =
            crate::utils::process_env::var("CLAUDE_CODE_REMOTE_SESSION_ID").truthy()
        {
            let ingress_url = crate::utils::process_env::var("SESSION_INGRESS_URL");
            // Skip for local dev - URLs won't persist
            if !crate::constants::product::is_remote_session_local(
                Some(&remote_session_id),
                ingress_url.as_deref(),
            ) {
                let session_url = crate::constants::product::get_remote_session_url(
                    &remote_session_id,
                    ingress_url.as_deref(),
                );
                return AttributionTexts {
                    commit: session_url.clone(),
                    pr: session_url,
                };
            }
        }
        return AttributionTexts::default();
    }

    // @[MODEL LAUNCH]: CC updates the hardcoded fallback model name below
    // (guards against codename leaks). For internal repos CC uses the real
    // model name via isInternalModelRepoCached(); that detector is unported,
    // so like CC's external-repo path we fall back to "Claude Opus 4.6" for
    // unrecognized models.
    let model = crate::utils::model::model::get_main_loop_model();
    let is_known_public_model =
        crate::utils::model::model::get_public_model_display_name(&model).is_some();
    let model_name = if is_known_public_model {
        crate::utils::model::model::get_public_model_name(&model)
    } else {
        "Claude Opus 4.6".to_string()
    };
    let default_attribution = format!(
        "🤖 Generated with [Claude Code]({})",
        crate::constants::product::PRODUCT_URL
    );
    let default_commit = format!("Co-Authored-By: {model_name} <noreply@anthropic.com>");

    let settings = crate::utils::settings::load_settings_from_disk().settings;

    // New attribution setting takes precedence over deprecated includeCoAuthoredBy
    if let Some(attribution) = &settings.attribution {
        return AttributionTexts {
            commit: attribution.commit.clone().unwrap_or(default_commit),
            pr: attribution.pr.clone().unwrap_or(default_attribution),
        };
    }

    // Backward compatibility: deprecated includeCoAuthoredBy setting
    if settings.include_co_authored_by == Some(false) {
        return AttributionTexts::default();
    }

    AttributionTexts {
        commit: default_commit,
        pr: default_attribution,
    }
}

#[cfg(test)]
mod phase_rs_d_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// Restores the process client type a test sets.
    struct ClientTypeGuard(String);

    impl ClientTypeGuard {
        fn set(client_type: &str) -> Self {
            let previous = crate::bootstrap::state::get_client_type();
            crate::bootstrap::state::set_client_type(client_type);
            Self(previous)
        }
    }

    impl Drop for ClientTypeGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::set_client_type(&self.0);
        }
    }

    /// CC `getAttributionTexts` (`utils/attribution.ts:56-67`): a remote
    /// session attributes commits and PRs to its session URL, and to nothing
    /// when it has no session id or is a local-dev session.
    #[test]
    fn a_remote_session_attributes_to_its_session_url_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _client = ClientTypeGuard::set("remote");
        let _ingress = EnvVarGuard::unset("SESSION_INGRESS_URL");

        let _id = EnvVarGuard::set("CLAUDE_CODE_REMOTE_SESSION_ID", "cse_abc");
        assert_eq!(
            get_attribution_texts(),
            AttributionTexts {
                commit: "https://claude.ai/code/session_abc".to_string(),
                pr: "https://claude.ai/code/session_abc".to_string(),
            }
        );
        {
            let _staging =
                EnvVarGuard::set("SESSION_INGRESS_URL", "https://ingress.staging.example");
            assert_eq!(
                get_attribution_texts().commit,
                "https://claude-ai.staging.ant.dev/code/session_abc"
            );
        }
        {
            // "Skip for local dev - URLs won't persist".
            let _local = EnvVarGuard::set("SESSION_INGRESS_URL", "http://localhost:4000");
            assert_eq!(get_attribution_texts(), AttributionTexts::default());
        }
        drop(_id);

        let _local_id = EnvVarGuard::set("CLAUDE_CODE_REMOTE_SESSION_ID", "session_local_1");
        assert_eq!(get_attribution_texts(), AttributionTexts::default());
        drop(_local_id);

        // `if (remoteSessionId)`: an empty id is no id.
        let _empty = EnvVarGuard::set("CLAUDE_CODE_REMOTE_SESSION_ID", "");
        assert_eq!(get_attribution_texts(), AttributionTexts::default());
        drop(_empty);
        let _unset = EnvVarGuard::unset("CLAUDE_CODE_REMOTE_SESSION_ID");
        assert_eq!(get_attribution_texts(), AttributionTexts::default());
    }
}
