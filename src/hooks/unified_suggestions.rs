//! Maps to: CC `hooks/unifiedSuggestions.ts`.
//!
//! The source hook deliberately owns the merge between file paths, MCP
//! resources and agent definitions.  The Rust producers remain in their
//! original owners (`file_suggestions.rs` and `load_agents_dir.rs`); this
//! module only adapts their rows into the one ranked result set consumed by
//! `use_typeahead`.

use crate::components::prompt_input::prompt_input_footer_suggestions::SuggestionItem;
use crate::services::mcp::types::ServerResource;
use crate::tools::agent_tool::agent_color_manager::get_agent_color;
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::utils::fuse::{BitapSearch, FuseKey, FuseOptions};
use crate::utils::truncate::truncate_to_width;
use indexmap::IndexMap;

const MAX_UNIFIED_SUGGESTIONS: usize = 15;
const DESCRIPTION_MAX_WIDTH: usize = 60;

#[derive(Clone, Debug)]
struct ScoredSuggestion {
    item: SuggestionItem,
    /// CC's cross-source currency: 0..1, **lower is better** (:196
    /// `sort((a, b) => a.score - b.score)`). File rows carry the rank from
    /// `FileIndex.search`; the other sources carry a Fuse.js score, which
    /// lives on the same 0..1 scale with `threshold: 0.6` (:176).
    score: f64,
    source_order: usize,
}

/// Fuse.js `threshold` from the source config (:176). Nothing scoring worse
/// than this would have been returned by `fuse.search` at all.
/// Maps to the source's Fuse construction (:174-184): `threshold: 0.6` and no
/// `ignoreLocation`, so `location: 0` / `distance: 100` stay at their defaults.
///
/// The `keys` table is all five the source declares (:177-183) — displayText 2,
/// name 3, server 1, description 1, agentType 3 — each key scoring with its
/// configured weight (a string search's index keys, `utils/fuse.rs`), so
/// `name` on an MCP row (four of the five keys) and `agentType` on an agent
/// row (three) weigh 3 alike.
fn fuse_options() -> FuseOptions {
    FuseOptions {
        threshold: 0.6,
        ..FuseOptions::default()
    }
}

fn description(value: &str) -> String {
    truncate_to_width(value, DESCRIPTION_MAX_WIDTH)
}

fn file_item(item: SuggestionItem, score: f64, source_order: usize) -> ScoredSuggestion {
    let mut metadata = item.metadata.unwrap_or_else(|| serde_json::json!({}));
    if !metadata.is_object() {
        metadata = serde_json::json!({});
    }
    if let Some(object) = metadata.as_object_mut() {
        object.insert("type".to_string(), serde_json::json!("file"));
        object.insert("score".to_string(), serde_json::json!(score));
    }
    ScoredSuggestion {
        item: SuggestionItem {
            metadata: Some(metadata),
            ..item
        },
        score,
        source_order,
    }
}

fn mcp_item(resource: &ServerResource, source_order: usize) -> SuggestionItem {
    let display = format!("{}:{}", resource.server, resource.uri);
    let description_text = resource
        .description
        .as_deref()
        .filter(|text| !text.is_empty())
        .or_else(|| (!resource.name.is_empty()).then_some(resource.name.as_str()))
        .unwrap_or(resource.uri.as_str());
    SuggestionItem {
        id: format!("mcp-resource-{}__{}", resource.server, resource.uri),
        display_text: display,
        tag: None,
        command_text: resource.uri.clone(),
        description: description(description_text),
        metadata: Some(serde_json::json!({
            "type": "mcp_resource",
            "server": resource.server,
            "uri": resource.uri,
            "sourceOrder": source_order,
        })),
        color: None,
    }
}

fn agent_item(agent: &AgentDefinition, source_order: usize) -> SuggestionItem {
    let color = get_agent_color(&agent.agent_type);
    SuggestionItem {
        id: format!("agent-{}", agent.agent_type),
        display_text: format!("{} (agent)", agent.agent_type),
        tag: None,
        command_text: agent.agent_type.clone(),
        description: description(&agent.when_to_use),
        metadata: Some(serde_json::json!({
            "type": "agent",
            "agentType": agent.agent_type,
            "color": color.map(|key| format!("{key:?}")),
            "sourceOrder": source_order,
        })),
        color,
    }
}

/// Maps to CC `generateAgentSuggestions` (`unifiedSuggestions.ts:77-108`).
/// Agent discovery uses a case-insensitive substring filter before the unified
/// Fuse pass; a fuzzy-only match must not make an agent row appear.
fn agent_matches_query(agent: &AgentDefinition, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    agent.agent_type.to_lowercase().contains(&query)
        || format!("{} (agent)", agent.agent_type)
            .to_lowercase()
            .contains(&query)
}

/// Maps to CC `generateUnifiedSuggestions(query, mcpResources, agents,
/// showOnEmpty)`.  File discovery remains asynchronous in its source owner;
/// this function is async only so the typeahead worker can await that exact
/// producer before ranking the merged rows.
pub async fn generate_unified_suggestions(
    query: &str,
    mcp_resources: &IndexMap<String, Vec<ServerResource>>,
    agents: &[AgentDefinition],
    show_on_empty: bool,
) -> Vec<SuggestionItem> {
    if query.is_empty() && !show_on_empty {
        return Vec::new();
    }

    let file_suggestions =
        crate::hooks::file_suggestions::generate_file_suggestions(query, show_on_empty).await;

    // CC `Object.values(mcpResources).flat()` (:137-138): servers in own-key
    // order, which is what breaks ties between equally scored resources.
    let mcp_sources: Vec<&ServerResource> =
        crate::utils::process_env::ecmascript_object_entries(mcp_resources)
            .into_iter()
            .flat_map(|(_, resources)| resources.iter())
            .collect();

    // Maps to CC `generateUnifiedSuggestions` (`unifiedSuggestions.ts:151-155`).
    // The empty-query branch concatenates sources in producer order and takes
    // the first 15 rows. It deliberately bypasses Fuse scoring.
    if query.is_empty() {
        let mut items = file_suggestions;
        let mut order = items.len();
        for &resource in &mcp_sources {
            items.push(mcp_item(resource, order));
            order += 1;
            if items.len() >= MAX_UNIFIED_SUGGESTIONS {
                return items.into_iter().take(MAX_UNIFIED_SUGGESTIONS).collect();
            }
        }
        for agent in agents {
            if agent_matches_query(agent, query) {
                items.push(agent_item(agent, order));
                order += 1;
                if items.len() >= MAX_UNIFIED_SUGGESTIONS {
                    break;
                }
            }
        }
        return items.into_iter().take(MAX_UNIFIED_SUGGESTIONS).collect();
    }

    let mut scored = Vec::new();
    let mut order = 0usize;
    for item in file_suggestions {
        // CC :167-169 — the file producer already ranked these, so the score
        // rides through as-is. `?? 0.5` is the source's "middle score if
        // missing" default, not a sentinel.
        let score = item
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("score"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.5);
        scored.push(file_item(item, score, order));
        order += 1;
    }

    // One searcher per query, scoring every non-file row — the source builds
    // one `new Fuse(nonFileSources, ...)` the same way (:174). CC keeps only
    // Fuse's best 15 (`limit: MAX_UNIFIED_SUGGESTIONS`, :186); scoring them all
    // gives the same final rows, since a 16th non-file row sorts behind 15
    // others under the merge's ascending score with ties in source order —
    // Fuse's own score-then-index order — and the merge also keeps 15.
    let fuse = BitapSearch::new(query, fuse_options());

    for &resource in &mcp_sources {
        let item = mcp_item(resource, order);
        // CC keys (:178-182) for an MCP row: displayText 2, name 3, server 1,
        // description 1. `uri` is deliberately absent from `keys` — it reaches
        // the match through `displayText`, which is `server:uri` (:141).
        // `name` carries the source's own `resource.name || resource.uri`
        // fallback (:147).
        let name = if resource.name.is_empty() {
            resource.uri.as_str()
        } else {
            resource.name.as_str()
        };
        let score = fuse.compute_score(&[
            FuseKey::new(&item.display_text, 2.0),
            FuseKey::new(name, 3.0),
            FuseKey::new(&resource.server, 1.0),
            FuseKey::new(&item.description, 1.0),
        ]);
        if let Some(score) = score {
            scored.push(ScoredSuggestion {
                item,
                score,
                source_order: order,
            });
        }
        order += 1;
    }
    for agent in agents {
        if !agent_matches_query(agent, query) {
            order += 1;
            continue;
        }
        let item = agent_item(agent, order);
        // CC keys for an agent row: displayText 2, description 1, agentType 3.
        // `name` and `server` do not exist on this source shape, so Fuse never
        // scores them.
        let score = fuse.compute_score(&[
            FuseKey::new(&item.display_text, 2.0),
            FuseKey::new(&item.description, 1.0),
            FuseKey::new(&agent.agent_type, 3.0),
        ]);
        if let Some(score) = score {
            scored.push(ScoredSuggestion {
                item,
                score,
                source_order: order,
            });
        }
        order += 1;
    }

    // CC :196 — one ascending comparator over every source. `source_order`
    // keeps the source's stable `[files, mcp, agents]` ordering for ties.
    scored.sort_by(|left, right| {
        left.score
            .partial_cmp(&right.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.source_order.cmp(&right.source_order))
            .then_with(|| left.item.id.cmp(&right.item.id))
    });
    scored
        .into_iter()
        .take(MAX_UNIFIED_SUGGESTIONS)
        .map(|entry| entry.item)
        .collect()
}

/// Stable source key used by the typeahead request cache.  A source update
/// must re-run the same query even when the user's input did not change.
/// It walks the map in its own order, so the same entries in another order
/// give another key.
pub fn source_key(
    mcp_resources: &IndexMap<String, Vec<ServerResource>>,
    agents: &[AgentDefinition],
) -> String {
    let mut key = String::new();
    for (server, resources) in mcp_resources {
        key.push_str(server);
        key.push(':');
        for resource in resources {
            key.push_str(&resource.uri);
            key.push('\u{0}');
            key.push_str(&resource.name);
            key.push('\u{0}');
            key.push_str(resource.description.as_deref().unwrap_or_default());
            key.push('\u{0}');
            key.push_str(resource.mime_type.as_deref().unwrap_or_default());
            key.push('|');
        }
        key.push(';');
    }
    key.push('#');
    for agent in agents {
        key.push_str(&agent.agent_type);
        key.push('|');
        key.push_str(&agent.when_to_use);
        key.push(';');
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_key_changes_when_mcp_or_agent_inputs_change() {
        let empty = IndexMap::new();
        assert_ne!(source_key(&empty, &[]), source_key(&empty, &[test_agent()]));
        let mut resources = IndexMap::new();
        resources.insert(
            "docs".to_string(),
            vec![ServerResource {
                server: "docs".into(),
                uri: "readme".into(),
                name: "README".into(),
                description: None,
                mime_type: None,
            }],
        );
        assert_ne!(source_key(&empty, &[]), source_key(&resources, &[]));
        let mut changed = resources.clone();
        changed.get_mut("docs").unwrap()[0].description = Some("Docs".into());
        assert_ne!(source_key(&resources, &[]), source_key(&changed, &[]));
    }

    fn test_agent() -> AgentDefinition {
        AgentDefinition::new(
            "reviewer",
            "review code",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        )
    }

    /// The scale is the contract. `:196` sorts files, MCP resources and agents
    /// through one ascending comparator, so every source has to land on the
    /// same 0..1 where lower wins — the shared Fuse port for the non-file
    /// rows, the `FileIndex.search` rank for the file rows. When these two
    /// drifted apart, any literal MCP/agent hit scored 0-2 against file scores
    /// in the billions and displaced every file row unconditionally.
    ///
    /// The engine's own behaviour is covered in `utils/fuse.rs`. What this
    /// pins is call-site specific: the configured weights the rows hand over.
    /// A weight-3 hit scores identically on an MCP row (which carries four of
    /// the five keys) and an agent row (three), whatever the row's other keys.
    #[test]
    fn key_weights_come_from_the_configured_table_not_the_row_shape() {
        let fuse = BitapSearch::new("alpha", fuse_options());
        // MCP row: displayText 2, name 3, server 1, description 1.
        let on_mcp_name = fuse
            .compute_score(&[
                FuseKey::new("docs:readme", 2.0),
                FuseKey::new("alpha", 3.0),
                FuseKey::new("docs", 1.0),
                FuseKey::new("", 1.0),
            ])
            .expect("name matches");
        // Agent row: displayText 2, description 1, agentType 3.
        let on_agent_type = fuse
            .compute_score(&[
                FuseKey::new("other (agent)", 2.0),
                FuseKey::new("", 1.0),
                FuseKey::new("alpha", 3.0),
            ])
            .expect("agentType matches");

        assert_eq!(
            on_mcp_name, on_agent_type,
            "a weight-3 hit scores the same whichever source shape carries it"
        );
        assert!(
            (0.0..=1.0).contains(&on_mcp_name),
            "and stays on the scale the file ranks share: {on_mcp_name}"
        );

        // The weight ordering still holds within one row.
        let on_mcp_description = fuse
            .compute_score(&[
                FuseKey::new("docs:readme", 2.0),
                FuseKey::new("other", 3.0),
                FuseKey::new("docs", 1.0),
                FuseKey::new("alpha", 1.0),
            ])
            .expect("description matches");
        assert!(
            on_mcp_name < on_mcp_description,
            "the weight-3 key beats the weight-1 key: {on_mcp_name} vs {on_mcp_description}"
        );
    }

    #[test]
    fn mcp_description_falls_back_from_empty_name_to_uri() {
        let item = mcp_item(
            &ServerResource {
                server: "docs".into(),
                uri: "readme".into(),
                name: String::new(),
                description: None,
                mime_type: None,
            },
            0,
        );
        assert_eq!(item.description, "readme");
    }
}
