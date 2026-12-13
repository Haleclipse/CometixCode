//! `availableModels` allowlist matching.
//! Maps to CC `utils/model/modelAllowlist.ts`.

use crate::utils::model::aliases::{is_model_alias, is_model_family_alias};
use crate::utils::model::model::parse_user_specified_model;
use crate::utils::model::model_strings::resolve_overridden_model;

/// Maps to: CC `utils/model/modelAllowlist.ts:10-20` `modelBelongsToFamily`.
fn model_belongs_to_family(model: &str, family: &str) -> bool {
    if model.contains(family) {
        return true;
    }
    if is_model_alias(model) {
        return parse_user_specified_model(model)
            .to_ascii_lowercase()
            .contains(family);
    }
    false
}

/// Maps to: CC `utils/model/modelAllowlist.ts:27-32` `prefixMatchesModel` — the
/// prefix has to end at a segment boundary, so `claude-opus-4-5` matches
/// `claude-opus-4-5-20251101` but not `claude-opus-4-50`.
fn prefix_matches_model(model_name: &str, prefix: &str) -> bool {
    let Some(rest) = model_name.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty() || rest.starts_with('-')
}

/// Maps to: CC `utils/model/modelAllowlist.ts:39-57` `modelMatchesVersionPrefix`.
fn model_matches_version_prefix(model: &str, entry: &str) -> bool {
    let resolved_model = if is_model_alias(model) {
        parse_user_specified_model(model).to_ascii_lowercase()
    } else {
        model.to_string()
    };

    if prefix_matches_model(&resolved_model, entry) {
        return true;
    }
    if !entry.starts_with("claude-")
        && prefix_matches_model(&resolved_model, &format!("claude-{entry}"))
    {
        return true;
    }
    false
}

/// Maps to: CC `utils/model/modelAllowlist.ts:65-87` `familyHasSpecificEntries`
/// — when the allowlist holds both `opus` and `opus-4-5`, the specific entry
/// wins and the family wildcard is ignored.
fn family_has_specific_entries(family: &str, allowlist: &[String]) -> bool {
    for entry in allowlist {
        if is_model_family_alias(entry) {
            continue;
        }
        let Some(index) = entry.find(family) else {
            continue;
        };
        let after_family = index + family.len();
        // Match at a segment boundary so `opusplan` does not narrow `opus`.
        if after_family == entry.len() || entry.as_bytes()[after_family] == b'-' {
            return true;
        }
    }
    false
}

/// Maps to: CC `utils/model/modelAllowlist.ts:100-170` `isModelAllowed`.
///
/// Matching tiers, in order: family aliases as wildcards (unless narrowed by a
/// more specific entry for the same family), version prefixes, and full model
/// IDs. An unset `availableModels` allows everything; an empty one blocks every
/// user-specified model.
pub fn is_model_allowed(model: &str) -> bool {
    let Some(available_models) = crate::utils::settings::get_initial_settings().available_models
    else {
        return true;
    };
    if available_models.is_empty() {
        return false;
    }

    let resolved_model = resolve_overridden_model(model);
    let normalized_model = resolved_model.trim().to_ascii_lowercase();
    let normalized_allowlist: Vec<String> = available_models
        .iter()
        .map(|entry| entry.trim().to_ascii_lowercase())
        .collect();

    // Direct match, skipping family aliases that specific entries have narrowed.
    if normalized_allowlist.contains(&normalized_model)
        && (!is_model_family_alias(&normalized_model)
            || !family_has_specific_entries(&normalized_model, &normalized_allowlist))
    {
        return true;
    }

    for entry in &normalized_allowlist {
        if is_model_family_alias(entry)
            && !family_has_specific_entries(entry, &normalized_allowlist)
            && model_belongs_to_family(&normalized_model, entry)
        {
            return true;
        }
    }

    // Bidirectional alias resolution for non-family entries.
    if is_model_alias(&normalized_model) {
        let resolved = parse_user_specified_model(&normalized_model).to_ascii_lowercase();
        if normalized_allowlist.contains(&resolved) {
            return true;
        }
    }

    for entry in &normalized_allowlist {
        if !is_model_family_alias(entry) && is_model_alias(entry) {
            if parse_user_specified_model(entry).to_ascii_lowercase() == normalized_model {
                return true;
            }
        }
    }

    for entry in &normalized_allowlist {
        if !is_model_family_alias(entry)
            && !is_model_alias(entry)
            && model_matches_version_prefix(&normalized_model, entry)
        {
            return true;
        }
    }

    false
}
