//! The 1M-context upgrade a model setting is entitled to.
//! Maps to CC `utils/model/contextWindowUpgradeCheck.ts`.

/// Maps to: CC `contextWindowUpgradeCheck.ts:9-31` `getAvailableUpgrade`'s
/// result.
struct AvailableUpgrade {
    alias: &'static str,
    name: &'static str,
    multiplier: u32,
}

/// Maps to: CC `contextWindowUpgradeCheck.ts:9-31` `getAvailableUpgrade`:
/// the `opus` or `sonnet` setting itself (not a resolved model ID), when its
/// 1M variant is accessible.
fn get_available_upgrade() -> Option<AvailableUpgrade> {
    let current_model_setting = crate::utils::model::model::get_user_specified_model_setting();
    match current_model_setting.as_deref() {
        Some("opus") if crate::utils::model::check_1m_access::check_opus_1m_access() => {
            Some(AvailableUpgrade {
                alias: "opus[1m]",
                name: "Opus 1M",
                multiplier: 5,
            })
        }
        Some("sonnet") if crate::utils::model::check_1m_access::check_sonnet_1m_access() => {
            Some(AvailableUpgrade {
                alias: "sonnet[1m]",
                name: "Sonnet 1M",
                multiplier: 5,
            })
        }
        _ => None,
    }
}

/// Maps to: CC `contextWindowUpgradeCheck.ts:35-48` `getUpgradeMessage`.
/// `context` is CC's `'warning' | 'tip'`; anything else is `null`.
pub fn get_upgrade_message(context: &str) -> Option<String> {
    let upgrade = get_available_upgrade()?;
    match context {
        "warning" => Some(format!("/model {}", upgrade.alias)),
        "tip" => Some(format!(
            "Tip: You have access to {} with {}x more context",
            upgrade.name, upgrade.multiplier
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, IsolatedModelOptions, TEST_ENV_LOCK};

    /// CC `contextWindowUpgradeCheck.ts`: only the `opus`/`sonnet` settings
    /// have an upgrade, worded per context; the 1M opt-out removes it.
    #[test]
    fn an_entitled_model_setting_has_its_1m_upgrade_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _enabled = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_1M_CONTEXT");
        for (setting, warning, tip) in [
            (
                "sonnet",
                "/model sonnet[1m]",
                "Tip: You have access to Sonnet 1M with 5x more context",
            ),
            (
                "opus",
                "/model opus[1m]",
                "Tip: You have access to Opus 1M with 5x more context",
            ),
        ] {
            let _isolation = IsolatedModelOptions::new(serde_json::json!({ "model": setting }));
            assert_eq!(get_upgrade_message("warning").as_deref(), Some(warning));
            assert_eq!(get_upgrade_message("tip").as_deref(), Some(tip));
            assert_eq!(get_upgrade_message("other"), None);
        }

        let _haiku = IsolatedModelOptions::new(serde_json::json!({ "model": "haiku" }));
        assert_eq!(get_upgrade_message("tip"), None);
        drop(_haiku);

        let _sonnet = IsolatedModelOptions::new(serde_json::json!({ "model": "sonnet" }));
        let _disabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_1M_CONTEXT", "1");
        assert_eq!(get_upgrade_message("tip"), None);
    }
}
