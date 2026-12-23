//! Maps to: CC `components/ContextVisualization.tsx`.
//!
//! Context analysis and suggestion generation remain in the analyzer/service
//! slices. This component owns the official context-usage visualization and
//! legend rendering from a caller-provided `ContextData` snapshot.

use crate::components::context_suggestions::ContextSuggestions;
use crate::utils::analyze_context::{
    CollapseStatusSnapshot, ContextAgentInfo, ContextCategory, ContextData,
    ContextSkillFrontmatterInfo, ContextSource,
};
use crate::utils::context_suggestions::generate_context_suggestions;
use crate::utils::file::get_display_path;
use crate::utils::format::format_tokens;
use crate::utils::string_utils::plural;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::BTreeMap;

const RESERVED_CATEGORY_NAME: &str = "Autocompact buffer";
const SOURCE_DISPLAY_ORDER: &[&str] = &["Project", "User", "Managed", "Plugin", "Built-in"];

#[derive(Clone, Debug, Default, Props)]
pub struct ContextVisualizationProps {
    pub data: ContextData,
}

pub trait ContextSourceItem: Clone {
    /// The source `getSourceDisplayName` names; `None` where it has no case.
    fn source(&self) -> Option<ContextSource>;
    fn tokens(&self) -> u64;
}

impl ContextSourceItem for ContextAgentInfo {
    fn source(&self) -> Option<ContextSource> {
        Some(self.source)
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }
}

impl ContextSourceItem for ContextSkillFrontmatterInfo {
    fn source(&self) -> Option<ContextSource> {
        crate::utils::analyze_context::command_source(self.source)
    }

    fn tokens(&self) -> u64 {
        self.tokens
    }
}

/// Maps to: CC `ContextVisualization.tsx#groupBySource`.
pub fn group_by_source<T: ContextSourceItem>(items: &[T]) -> Vec<(String, Vec<T>)> {
    let mut groups: BTreeMap<String, Vec<T>> = BTreeMap::new();
    // An item without a display name lands in CC's `undefined` group, which
    // `SOURCE_DISPLAY_ORDER` never lists.
    for item in items {
        let Some(source) = item.source() else {
            continue;
        };
        groups
            .entry(source.display_name().to_string())
            .or_default()
            .push(item.clone());
    }
    for group in groups.values_mut() {
        group.sort_by_key(|item| std::cmp::Reverse(item.tokens()));
    }
    SOURCE_DISPLAY_ORDER
        .iter()
        .filter_map(|source| {
            groups
                .remove(*source)
                .map(|items| ((*source).to_string(), items))
        })
        .collect()
}

/// Maps to: CC `ContextVisualization.tsx` visible-category filter.
pub fn visible_context_categories(categories: &[ContextCategory]) -> Vec<ContextCategory> {
    categories
        .iter()
        .filter(|cat| {
            cat.tokens > 0
                && cat.name != "Free space"
                && cat.name != RESERVED_CATEGORY_NAME
                && !cat.is_deferred
        })
        .cloned()
        .collect()
}

/// Maps to: CC `ContextVisualization.tsx#CollapseStatus` summary copy.
pub fn collapse_status_lines(status: Option<&CollapseStatusSnapshot>) -> Vec<String> {
    let Some(s) = status else {
        return Vec::new();
    };
    if !s.enabled {
        return Vec::new();
    }
    let mut parts = Vec::new();
    if s.collapsed_spans > 0 {
        parts.push(format!(
            "{} {} summarized ({} msgs)",
            s.collapsed_spans,
            plural(s.collapsed_spans as usize, "span", None),
            s.collapsed_messages
        ));
    }
    if s.staged_spans > 0 {
        parts.push(format!("{} staged", s.staged_spans));
    }
    let summary = if !parts.is_empty() {
        parts.join(", ")
    } else if s.total_spawns > 0 {
        format!(
            "{} {}, nothing staged yet",
            s.total_spawns,
            plural(s.total_spawns as usize, "spawn", None)
        )
    } else {
        "waiting for first trigger".to_string()
    };
    let mut lines = vec![format!("Context strategy: collapse ({summary})")];
    if s.total_errors > 0 {
        let last = s
            .last_error
            .as_ref()
            .map(|err| format!(" (last: {})", err.chars().take(60).collect::<String>()))
            .unwrap_or_default();
        lines.push(format!(
            "Collapse errors: {}/{} spawns failed{}",
            s.total_errors, s.total_spawns, last
        ));
    } else if s.empty_spawn_warning_emitted {
        lines.push(format!(
            "Collapse idle: {} consecutive empty runs",
            s.total_empty_spawns
        ));
    }
    lines
}

fn percent(tokens: u64, raw_max_tokens: u64) -> String {
    if raw_max_tokens == 0 {
        "0.0%".to_string()
    } else {
        // CC `toFixed(1)`: a tie rounds up, where `{:.1}` rounds it to even.
        format!(
            "{}%",
            ryu_js::Buffer::new()
                .format_to_fixed((tokens as f64 / raw_max_tokens as f64) * 100.0, 1)
        )
    }
}

fn category_symbol(category_name: &str, fullness: f32) -> &'static str {
    if category_name == "Free space" {
        "⛶ "
    } else if category_name == RESERVED_CATEGORY_NAME {
        "⛝ "
    } else if fullness >= 0.7 {
        "⛁ "
    } else {
        "⛀ "
    }
}

/// Maps to: CC `components/ContextVisualization.tsx#ContextVisualization`.
#[component]
pub fn ContextVisualization(
    props: &ContextVisualizationProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let data = props.data.clone();
    let visible_categories = visible_context_categories(&data.categories);
    let has_deferred_mcp_tools = data
        .categories
        .iter()
        .any(|cat| cat.is_deferred && cat.name.contains("MCP"));
    let autocompact_category = data
        .categories
        .iter()
        .find(|cat| cat.name == RESERVED_CATEGORY_NAME && cat.tokens > 0)
        .cloned();
    let free_space_tokens = data
        .categories
        .iter()
        .find(|cat| cat.name == "Free space")
        .map(|cat| cat.tokens)
        .unwrap_or(0);
    let collapse_lines = collapse_status_lines(data.collapse_status.as_ref());
    let suggestions = generate_context_suggestions(&data);

    element! {
        View(flex_direction: FlexDirection::Column, padding_left: 1u32) {
            Text(content: "Context Usage".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
            View(flex_direction: FlexDirection::Row, column_gap: 2u32) {
                View(flex_direction: FlexDirection::Column, flex_shrink: 0.0f32) {
                    #(data.grid_rows.iter().map(|row| element! {
                        View(flex_direction: FlexDirection::Row, margin_left: -1i32) {
                            #(row.iter().map(|square| {
                                let dim = square.category_name == "Free space";
                                element! {
                                    Text(
                                        content: category_symbol(&square.category_name, square.square_fullness).to_string(),
                                        color: if dim { theme.inactive } else { square.color },
                                        wrap: TextWrap::NoWrap,
                                    )
                                }
                            }).collect::<Vec<_>>())
                        }
                    }).collect::<Vec<_>>())
                }
                // CC `:187` `flexShrink={0}`: a line longer than the space
                // left beside the grid keeps its one-line layout and wraps as
                // it is painted (`render-node-to-output.ts:568`), so what
                // wraps lands on the line below, which is painted after it.
                // Yoga still measures the column at most as wide as the row,
                // so a line longer than that is laid out on several.
                View(flex_direction: FlexDirection::Column, flex_shrink: 0.0f32, max_width: 100pct) {
                    Text(content: format!("{} · {}/{} tokens ({}%)", data.model, format_tokens(data.total_tokens), format_tokens(data.raw_max_tokens), data.percentage), color: theme.inactive)
                    #(collapse_lines.into_iter().enumerate().map(|(idx, line)| element! {
                        Text(content: line, color: if idx == 0 { theme.inactive } else { theme.warning }, wrap: TextWrap::Wrap)
                    }).collect::<Vec<_>>())
                    Text(content: " ".to_string(), wrap: TextWrap::NoWrap)
                    Text(content: "Estimated usage by category".to_string(), color: theme.inactive, italic: true, wrap: TextWrap::NoWrap)
                    #(visible_categories.into_iter().map(|cat| {
                        let token_display = format_tokens(cat.tokens);
                        let percent_display = percent(cat.tokens, data.raw_max_tokens);
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "⛁".to_string(), color: cat.color)
                                Text(content: format!(" {}: ", cat.name))
                                Text(content: format!("{token_display} tokens ({percent_display})"), color: theme.inactive)
                            }
                        }
                    }).collect::<Vec<_>>())
                    #(if free_space_tokens > 0 {
                        Some(element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "⛶".to_string(), color: theme.inactive)
                                Text(content: " Free space: ".to_string())
                                Text(content: format!("{} ({})", format_tokens(free_space_tokens), percent(free_space_tokens, data.raw_max_tokens)), color: theme.inactive)
                            }
                        })
                    } else { None })
                    #(autocompact_category.map(|cat| element! {
                        View(flex_direction: FlexDirection::Row) {
                            Text(content: "⛝".to_string(), color: cat.color)
                            Text(content: format!(" {}: ", cat.name), color: theme.inactive)
                            Text(content: format!("{} tokens ({})", format_tokens(cat.tokens), percent(cat.tokens, data.raw_max_tokens)), color: theme.inactive)
                        }
                    }))
                }
            }

            View(flex_direction: FlexDirection::Column, margin_left: -1i32) {
                #(if data.mcp_tools.is_empty() { None } else {
                    let loaded = data.mcp_tools.iter().filter(|tool| tool.is_loaded).cloned().collect::<Vec<_>>();
                    let available = data.mcp_tools.iter().filter(|tool| !tool.is_loaded).cloned().collect::<Vec<_>>();
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "MCP tools".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                                Text(content: format!(" · /mcp{}", if has_deferred_mcp_tools { " (loaded on-demand)" } else { "" }), color: theme.inactive, wrap: TextWrap::NoWrap)
                            }
                            #(if has_deferred_mcp_tools {
                                let mut blocks = Vec::<AnyElement<'static>>::new();
                                if !loaded.is_empty() {
                                    blocks.push(element! {
                                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                            Text(content: "Loaded".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                                            #(loaded.iter().map(|tool| element! {
                                                View(flex_direction: FlexDirection::Row) {
                                                    Text(content: format!("└ {}: ", tool.name), wrap: TextWrap::Wrap)
                                                    View(flex_shrink: 0.0f32) {
                                                        Text(content: format!("{} tokens", format_tokens(tool.tokens)), color: theme.inactive, wrap: TextWrap::NoWrap)
                                                    }
                                                }
                                            }).collect::<Vec<_>>())
                                        }
                                    }.into_any());
                                }
                                if !available.is_empty() {
                                    blocks.push(element! {
                                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                            Text(content: "Available".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                                            #(available.iter().map(|tool| element! {
                                                Text(content: format!("└ {}", tool.name), color: theme.inactive, wrap: TextWrap::Wrap)
                                            }).collect::<Vec<_>>())
                                        }
                                    }.into_any());
                                }
                                blocks
                            } else {
                                data.mcp_tools.iter().map(|tool| element! {
                                    View(flex_direction: FlexDirection::Row) {
                                        Text(content: format!("└ {}: ", tool.name), wrap: TextWrap::Wrap)
                                        View(flex_shrink: 0.0f32) {
                                            Text(content: format!("{} tokens", format_tokens(tool.tokens)), color: theme.inactive, wrap: TextWrap::NoWrap)
                                        }
                                    }
                                }.into_any()).collect::<Vec<_>>()
                            })
                        }
                    })
                })

                #(if data.agents.is_empty() { None } else {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "Custom agents".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                                Text(content: " · /agents".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                            }
                            #(group_by_source(&data.agents).into_iter().map(|(source, agents)| element! {
                                View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                    Text(content: source, color: theme.inactive, wrap: TextWrap::NoWrap)
                                    #(agents.into_iter().map(|agent| element! {
                                        View(flex_direction: FlexDirection::Row) {
                                            Text(content: format!("└ {}: ", agent.agent_type), wrap: TextWrap::Wrap)
                                            View(flex_shrink: 0.0f32) {
                                                Text(content: format!("{} tokens", format_tokens(agent.tokens)), color: theme.inactive, wrap: TextWrap::NoWrap)
                                            }
                                        }
                                    }).collect::<Vec<_>>())
                                }
                            }).collect::<Vec<_>>())
                        }
                    })
                })

                #(if data.memory_files.is_empty() { None } else {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "Memory files".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                                Text(content: " · /memory".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                            }
                            // CC `:387-390` `<Box><Text>└ {path}: </Text><Text
                            // dimColor>{tokens} tokens</Text></Box>`: a path longer
                            // than the row wraps under itself (PORTING.md `Ink row
                            // box holding wrapping text`; the other name/count rows
                            // here follow it). Yoga shrinks both texts by their
                            // basis, so a name that nearly fills the row squeezes
                            // the count onto two lines as well; here only the name
                            // shrinks and the count keeps its width (UI-047). Two
                            // NoWrap texts ran past the row, and the rows below drew
                            // over what spilled.
                            #(data.memory_files.iter().map(|file| element! {
                                View(flex_direction: FlexDirection::Row) {
                                    Text(content: format!("└ {}: ", get_display_path(&file.path)), wrap: TextWrap::Wrap)
                                    View(flex_shrink: 0.0f32) {
                                        Text(content: format!("{} tokens", format_tokens(file.tokens)), color: theme.inactive, wrap: TextWrap::NoWrap)
                                    }
                                }
                            }).collect::<Vec<_>>())
                        }
                    })
                })

                #(if let Some(skills) = data.skills.clone() {
                    if skills.tokens > 0 {
                        Some(element! {
                            View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                View(flex_direction: FlexDirection::Row) {
                                    Text(content: "Skills".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                                    Text(content: " · /skills".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                                }
                                #(group_by_source(&skills.skill_frontmatter).into_iter().map(|(source, skills)| element! {
                                    View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                        Text(content: source, color: theme.inactive, wrap: TextWrap::NoWrap)
                                        #(skills.into_iter().map(|skill| element! {
                                            View(flex_direction: FlexDirection::Row) {
                                                Text(content: format!("└ {}: ", skill.name), wrap: TextWrap::Wrap)
                                                View(flex_shrink: 0.0f32) {
                                                    Text(content: format!("{} tokens", format_tokens(skill.tokens)), color: theme.inactive, wrap: TextWrap::NoWrap)
                                                }
                                            }
                                        }).collect::<Vec<_>>())
                                    }
                                }).collect::<Vec<_>>())
                            }
                        })
                    } else { None }
                } else { None })
            }
            ContextSuggestions(suggestions: suggestions)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::analyze_context::{ContextGridSquare, ContextMemoryFileInfo};
    use crate::utils::theme;

    /// CC `:387-390`: a memory file path longer than the row wraps under
    /// itself; the next file starts below it. The count stays on the first
    /// line at full width, where Yoga would also squeeze it once the name
    /// nearly fills the row (UI-047). Two NoWrap texts used to run past the
    /// row, and the next row drew over what spilled (kitty `/context` at 80
    /// columns lost `tokens` and the path's tail). Where the path breaks is
    /// UI-013's concern, so the assertions only fix what reaches the screen.
    #[test]
    fn a_long_memory_file_path_wraps_without_losing_its_count() {
        let data = ContextData {
            memory_files: vec![
                ContextMemoryFileInfo {
                    path: "/repo/one/two/three/four/five/six/seven/eight/nine/CLAUDE.md"
                        .to_string(),
                    file_type: "Project".to_string(),
                    tokens: 738,
                },
                ContextMemoryFileInfo {
                    path: "/repo/CLAUDE.md".to_string(),
                    file_type: "Project".to_string(),
                    tokens: 6_000,
                },
            ],
            ..ContextData::default()
        };
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                View(width: 50u32) {
                    ContextVisualization(data: data)
                }
            }
        }
        .render(Some(50))
        .to_string();
        let rows = text
            .lines()
            .map(str::trim_end)
            .skip_while(|line| !line.contains("Memory files"))
            .skip(1)
            .take(3)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3, "canvas=\n{text}");
        let head = rows[0]
            .strip_suffix("738 tokens")
            .unwrap_or_else(|| panic!("count on the first line, canvas=\n{text}"));
        assert!(!rows[1].starts_with('└'), "canvas=\n{text}");
        assert_eq!(
            format!("{}{}", head.trim_end(), rows[1].trim()),
            "└ /repo/one/two/three/four/five/six/seven/eight/nine/CLAUDE.md:",
            "canvas=\n{text}"
        );
        assert_eq!(rows[2], "└ /repo/CLAUDE.md: 6k tokens", "canvas=\n{text}");
    }

    /// CC `:187-262` beside a 1M model's 20-cell grid at 80 columns: a legend
    /// line longer than what is left wraps instead of losing its tail, and a
    /// title longer than the whole row pushes the lines below it down. The
    /// rows are what CC's own Ink paints for the same tree.
    #[test]
    fn a_legend_line_too_long_for_the_space_beside_the_grid_wraps() {
        let legend = |model: &str, raw_max_tokens: u64, percentage: u64| {
            let square = ContextGridSquare {
                category_name: "Free space".to_string(),
                color: Color::Reset,
                is_filled: true,
                tokens: 0,
                percentage: 0,
                square_fullness: 1.0,
            };
            let data = ContextData {
                categories: vec![ContextCategory {
                    name: RESERVED_CATEGORY_NAME.to_string(),
                    tokens: 33_000,
                    color: Color::Reset,
                    is_deferred: false,
                }],
                total_tokens: 27_100,
                raw_max_tokens,
                percentage,
                grid_rows: vec![vec![square; 20]; 10],
                model: model.to_string(),
                ..ContextData::default()
            };
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ContextVisualization(data: data)
                }
            }
            .render(Some(80))
            .to_string()
            .lines()
            .map(|line| line.chars().skip(40).collect::<String>().trim().to_string())
            .collect::<Vec<_>>()
        };

        let rows = legend("deepseek/deepseek-v4.1-flash[1m]", 1_000_000, 3);
        assert_eq!(rows[1], "deepseek/deepseek-v4.1-flash[1m] ·", "{rows:#?}");
        assert!(rows[2].ends_with(".1k/1m tokens (3%)"), "{rows:#?}");
        assert_eq!(
            rows[3..6],
            [
                "Estimated usage by category",
                "⛝ Autocompact buffer: 33k tokens",
                "(3.3%)"
            ],
            "{rows:#?}"
        );

        let rows = legend(
            "arn:aws:bedrock:us-east-1:123456789012:application-inference-profile/a1b2c3d4e5f6",
            200_000,
            14,
        );
        assert!(
            rows[3].ends_with("27.1k/200k tokens (14%)"),
            "the title keeps its count, {rows:#?}"
        );
        assert_eq!(rows[4], "Estimated usage by category", "{rows:#?}");
    }

    /// CC `:202` `toFixed(1)`.
    #[test]
    fn percentages_round_a_tie_up_like_official() {
        assert_eq!(percent(500, 200_000), "0.3%");
        assert_eq!(percent(33_000, 1_000_000), "3.3%");
    }
}
