//! Maps to: CC `components/ValidationErrorsList.tsx`.
//!
//! The official component groups validation errors by file, sorts paths,
//! treeifies dot-notation paths, and deduplicates suggestion/docLink pairs. This
//! port preserves that data shaping and renders it with iocraft text colors.

use crate::utils::settings::ValidationError;
use crate::utils::theme::Theme;
use crate::utils::treeify::{TreeNode, TreeifyOptions, set_dot_path, treeify};
use iocraft::prelude::*;
use std::collections::{BTreeMap, HashSet};

/// Maps to: CC `components/ValidationErrorsList.tsx` `buildNestedTree`.
pub fn build_nested_tree(errors: &[ValidationError]) -> TreeNode {
    let mut tree = TreeNode::new();

    for error in errors {
        if error.path.is_empty() {
            set_dot_path(&mut tree, "", error.message.clone());
            continue;
        }

        let mut modified_path = error.path.clone();
        if let Some(invalid_value) = &error.invalid_value {
            let path_parts: Vec<&str> = error.path.split('.').collect();
            if !path_parts.is_empty() {
                let mut new_path_parts = Vec::new();
                for (index, part) in path_parts.iter().enumerate() {
                    if part.is_empty() {
                        continue;
                    }
                    // CC `:37-40` `!isNaN(parseInt(part, 10))`: a numeric prefix
                    // or sign counts.
                    let is_numeric =
                        !crate::utils::string_utils::js_parse_int(part, Some(10)).is_nan();
                    if is_numeric && index == path_parts.len().saturating_sub(1) {
                        new_path_parts.push(format!("\"{invalid_value}\""));
                    } else {
                        new_path_parts.push((*part).to_string());
                    }
                }
                modified_path = new_path_parts.join(".");
            }
        }

        set_dot_path(&mut tree, &modified_path, error.message.clone());
    }

    tree
}

/// Maps to: CC `components/ValidationErrorsList.tsx` suggestion/docLink pair
/// deduplication.
pub fn unique_suggestion_doc_pairs(
    errors: &[ValidationError],
) -> Vec<(Option<String>, Option<String>)> {
    let mut seen = HashSet::new();
    let mut pairs = Vec::new();

    for error in errors {
        if error.suggestion.is_none() && error.doc_link.is_none() {
            continue;
        }
        let key = format!(
            "{}|{}",
            error.suggestion.as_deref().unwrap_or_default(),
            error.doc_link.as_deref().unwrap_or_default()
        );
        if seen.insert(key) {
            pairs.push((error.suggestion.clone(), error.doc_link.clone()));
        }
    }

    pairs
}

fn sorted_errors_by_file(errors: &[ValidationError]) -> BTreeMap<String, Vec<ValidationError>> {
    let mut errors_by_file: BTreeMap<String, Vec<ValidationError>> = BTreeMap::new();
    for error in errors {
        let file = error
            .file
            .clone()
            .unwrap_or_else(|| "(file not specified)".to_string());
        errors_by_file.entry(file).or_default().push(error.clone());
    }

    for file_errors in errors_by_file.values_mut() {
        file_errors.sort_by(|a, b| match (a.path.is_empty(), b.path.is_empty()) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.path.cmp(&b.path),
        });
    }

    errors_by_file
}

#[derive(Default, Props)]
pub struct ValidationErrorsListProps {
    pub errors: Vec<ValidationError>,
}

/// Maps to: CC `components/ValidationErrorsList.tsx` `ValidationErrorsList`.
#[component]
pub fn ValidationErrorsList(
    props: &mut ValidationErrorsListProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    if props.errors.is_empty() {
        return element! { View() }.into_any();
    }

    let errors_by_file = sorted_errors_by_file(&props.errors);

    element! {
        View(flex_direction: FlexDirection::Column) {
            #(errors_by_file.into_iter().map(|(file, file_errors)| {
                let error_tree = build_nested_tree(&file_errors);
                let tree_output = treeify(&error_tree, TreeifyOptions::default());
                let pairs = unique_suggestion_doc_pairs(&file_errors);
                element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: file)
                        View(padding_left: 1u32) {
                            Text(content: tree_output, color: theme.inactive, wrap: TextWrap::Wrap)
                        }
                        #(if pairs.is_empty() {
                            None
                        } else {
                            Some(element! {
                                View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                    #(pairs.into_iter().map(|(suggestion, doc_link)| {
                                        element! {
                                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                                #(suggestion.map(|suggestion| element! {
                                                    Text(content: suggestion, color: theme.inactive, wrap: TextWrap::Wrap)
                                                }))
                                                #(doc_link.map(|doc_link| element! {
                                                    Text(content: format!("Learn more: {doc_link}"), color: theme.inactive, wrap: TextWrap::Wrap)
                                                }))
                                            }
                                        }
                                    }))
                                }
                            })
                        })
                    }
                }
            }))
        }
    }.into_any()
}
