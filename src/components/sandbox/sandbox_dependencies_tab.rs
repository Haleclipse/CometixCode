//! Maps to: CC `components/sandbox/SandboxDependenciesTab.tsx`.

use crate::utils::sandbox::sandbox_adapter::SandboxDependencyCheck;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct SandboxDependenciesTabProps {
    pub dep_check: SandboxDependencyCheck,
}

/// `SandboxDependenciesTab.tsx:11` `getPlatform()`.
fn platform_name() -> &'static str {
    crate::utils::platform::get_platform().as_str()
}

pub fn dependency_flags(
    dep_check: &SandboxDependencyCheck,
) -> (bool, bool, bool, bool, Vec<String>) {
    let rg_missing = dep_check
        .errors
        .iter()
        .any(|error| error.contains("ripgrep"));
    let bwrap_missing = dep_check.errors.iter().any(|error| error.contains("bwrap"));
    let socat_missing = dep_check.errors.iter().any(|error| error.contains("socat"));
    let seccomp_missing = !dep_check.warnings.is_empty();
    let other_errors = dep_check
        .errors
        .iter()
        .filter(|error| {
            !error.contains("ripgrep") && !error.contains("bwrap") && !error.contains("socat")
        })
        .cloned()
        .collect::<Vec<_>>();
    (
        rg_missing,
        bwrap_missing,
        socat_missing,
        seccomp_missing,
        other_errors,
    )
}

#[component]
pub fn SandboxDependenciesTab(
    props: &SandboxDependenciesTabProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let platform = platform_name();
    let is_mac = platform == "macos";
    let (rg_missing, bwrap_missing, socat_missing, seccomp_missing, other_errors) =
        dependency_flags(&props.dep_check);
    let rg_install_hint = if is_mac {
        "brew install ripgrep"
    } else {
        "apt install ripgrep"
    };
    // CC `:36-97`: each status line is one default-`wrap` `<Text>` flow: an
    // uncolored label with the colored status (and seccomp's dimmed note)
    // nested inside it.
    let tinted = |text: &str, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    let seatbelt_line = vec![
        StyledSegment::new("seatbelt: "),
        tinted("built-in (macOS)", theme.success),
    ];
    let rg_line = vec![
        StyledSegment::new("ripgrep (rg): "),
        if rg_missing {
            tinted("not found", theme.error)
        } else {
            tinted("found", theme.success)
        },
    ];
    let bwrap_line = vec![
        StyledSegment::new("bubblewrap (bwrap): "),
        if bwrap_missing {
            tinted("not installed", theme.error)
        } else {
            tinted("installed", theme.success)
        },
    ];
    let socat_line = vec![
        StyledSegment::new("socat: "),
        if socat_missing {
            tinted("not installed", theme.error)
        } else {
            tinted("installed", theme.success)
        },
    ];
    let mut seccomp_line = vec![
        StyledSegment::new("seccomp filter: "),
        if seccomp_missing {
            tinted("not installed", theme.warning)
        } else {
            tinted("installed", theme.success)
        },
    ];
    if seccomp_missing {
        seccomp_line.push(tinted(
            " (required to block unix domain sockets)",
            theme.inactive,
        ));
    }

    element! {
        // CC `:35` `gap={1}`: a blank line between the entries, each its own
        // box.
        View(flex_direction: FlexDirection::Column, padding_top: 1u32, padding_bottom: 1u32, gap: 1u32) {
            #(if is_mac {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(seatbelt_line), wrap: TextWrap::Wrap)
                    }
                })
            } else { None })
            View(flex_direction: FlexDirection::Column) {
                Text(segments: Some(rg_line), wrap: TextWrap::Wrap)
                #(if rg_missing { Some(element! { Text(content: format!("  · {rg_install_hint}"), color: theme.inactive, wrap: TextWrap::Wrap) }) } else { None })
            }
            #(if !is_mac {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(bwrap_line), wrap: TextWrap::Wrap)
                        #(if bwrap_missing { Some(element! { Text(content: "  · apt install bubblewrap".to_string(), color: theme.inactive, wrap: TextWrap::Wrap) }) } else { None })
                    }
                })
            } else { None })
            #(if !is_mac {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(socat_line), wrap: TextWrap::Wrap)
                        #(if socat_missing { Some(element! { Text(content: "  · apt install socat".to_string(), color: theme.inactive, wrap: TextWrap::Wrap) }) } else { None })
                    }
                })
            } else { None })
            #(if !is_mac {
                Some(element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(segments: Some(seccomp_line), wrap: TextWrap::Wrap)
                        #(if seccomp_missing {
                            Some(element! {
                                View(flex_direction: FlexDirection::Column) {
                                    Text(content: "  · npm install -g @anthropic-ai/sandbox-runtime".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                                    Text(content: "  · or copy vendor/seccomp/* from sandbox-runtime and set".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                                    Text(content: "    sandbox.seccomp.bpfPath and applyPath in settings.json".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                                }
                            })
                        } else { None })
                    }
                })
            } else { None })
            #(other_errors.into_iter().map(|error| element! {
                Text(content: error, color: theme.error, wrap: TextWrap::Wrap)
            }))
        }
    }
}
