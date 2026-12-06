//! Maps to: CC
//! `components/permissions/ComputerUseApproval/ComputerUseApproval.tsx`.
//!
//! Computer-use approval UI and response shaping. The TCC panel mirrors the
//! official `execFileNoThrow('open', ...)` behavior with a no-throw spawn.
//! Both panels are a `Dialog` around the shared `<Select onCancel>`, as CC's
//! are, the Select's state in a carrier inside the Dialog (PORTING L1) so its
//! keys come before the Dialog's `confirm:no`, as the child's do in CC. CC
//! renders this from the computer-use runtime
//! (`utils/computerUse/wrapper.tsx:385`), which is not ported, so nothing
//! mounts it yet; a mount will want a key per request, as CC remounts it.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::constants::figures::MAIN_SYMBOLS;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CuGrantFlags {
    pub clipboard_read: bool,
    pub clipboard_write: bool,
    pub system_key_combos: bool,
}

/// Maps to: CC `DEFAULT_GRANT_FLAGS` from
/// `@ant/computer-use-mcp/types`.
pub const DEFAULT_GRANT_FLAGS: CuGrantFlags = CuGrantFlags {
    clipboard_read: false,
    clipboard_write: false,
    system_key_combos: false,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuResolvedApp {
    pub bundle_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuAppRequest {
    pub requested_name: String,
    pub resolved: Option<CuResolvedApp>,
    pub already_granted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CuTccState {
    pub accessibility: bool,
    pub screen_recording: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuHiddenApp {
    pub bundle_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CuPermissionRequest {
    pub request_id: String,
    pub reason: Option<String>,
    pub apps: Vec<CuAppRequest>,
    pub requested_flags: CuGrantFlags,
    pub tcc_state: Option<CuTccState>,
    pub will_hide: Vec<CuHiddenApp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppGrant {
    pub bundle_id: String,
    pub display_name: String,
    pub granted_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDenial {
    pub bundle_id: String,
    pub reason: AppDenialReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppDenialReason {
    UserDenied,
    NotInstalled,
}

impl AppDenialReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserDenied => "user_denied",
            Self::NotInstalled => "not_installed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuPermissionResponse {
    pub granted: Vec<AppGrant>,
    pub denied: Vec<AppDenial>,
    pub flags: CuGrantFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentinelCategory {
    Shell,
    Filesystem,
    SystemSettings,
}

impl SentinelCategory {
    pub fn warning_text(self) -> &'static str {
        match self {
            Self::Shell => "equivalent to shell access",
            Self::Filesystem => "can read/write any file",
            Self::SystemSettings => "can change system settings",
        }
    }
}

/// Maps to: CC `getSentinelCategory(...)` from
/// `@ant/computer-use-mcp/sentinelApps`.
pub fn get_sentinel_category(bundle_id: &str) -> Option<SentinelCategory> {
    match bundle_id {
        "com.apple.Terminal"
        | "com.googlecode.iterm2"
        | "com.microsoft.VSCode"
        | "dev.warp.Warp-Stable"
        | "com.github.wez.wezterm"
        | "io.alacritty"
        | "net.kovidgoyal.kitty"
        | "com.jetbrains.intellij"
        | "com.jetbrains.pycharm" => Some(SentinelCategory::Shell),
        "com.apple.finder" => Some(SentinelCategory::Filesystem),
        "com.apple.systempreferences" => Some(SentinelCategory::SystemSettings),
        _ => None,
    }
}

pub fn deny_all_computer_use_response() -> CuPermissionResponse {
    CuPermissionResponse {
        granted: Vec::new(),
        denied: Vec::new(),
        flags: DEFAULT_GRANT_FLAGS,
    }
}

fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        singular.to_string()
    } else {
        format!("{singular}s")
    }
}

/// Maps to: CC initial `checked` set in `ComputerUseAppListPanel`.
pub fn default_checked_bundle_ids(request: &CuPermissionRequest) -> BTreeSet<String> {
    request
        .apps
        .iter()
        .filter(|app| !app.already_granted)
        .filter_map(|app| {
            app.resolved
                .as_ref()
                .map(|resolved| resolved.bundle_id.clone())
        })
        .collect()
}

/// Maps to: CC `requestedFlagKeys` memo.
pub fn requested_flag_keys(flags: CuGrantFlags) -> Vec<&'static str> {
    let mut keys = Vec::new();
    if flags.clipboard_read {
        keys.push("clipboardRead");
    }
    if flags.clipboard_write {
        keys.push("clipboardWrite");
    }
    if flags.system_key_combos {
        keys.push("systemKeyCombos");
    }
    keys
}

/// Maps to: CC `respond(allow)` in `ComputerUseAppListPanel`.
pub fn computer_use_approval_response(
    request: &CuPermissionRequest,
    checked: &BTreeSet<String>,
    allow: bool,
    now_ms: i64,
) -> CuPermissionResponse {
    if !allow {
        return deny_all_computer_use_response();
    }

    let granted = request
        .apps
        .iter()
        .filter_map(|app| {
            let resolved = app.resolved.as_ref()?;
            checked.contains(&resolved.bundle_id).then(|| AppGrant {
                bundle_id: resolved.bundle_id.clone(),
                display_name: resolved.display_name.clone(),
                granted_at: now_ms,
            })
        })
        .collect::<Vec<_>>();
    let denied = request
        .apps
        .iter()
        .filter(|app| {
            app.resolved
                .as_ref()
                .is_none_or(|resolved| !checked.contains(&resolved.bundle_id))
        })
        .map(|app| AppDenial {
            bundle_id: app
                .resolved
                .as_ref()
                .map(|resolved| resolved.bundle_id.clone())
                .unwrap_or_else(|| app.requested_name.clone()),
            reason: if app.resolved.is_some() {
                AppDenialReason::UserDenied
            } else {
                AppDenialReason::NotInstalled
            },
        })
        .collect::<Vec<_>>();

    CuPermissionResponse {
        granted,
        denied,
        flags: CuGrantFlags {
            clipboard_read: request.requested_flags.clipboard_read,
            clipboard_write: request.requested_flags.clipboard_write,
            system_key_combos: request.requested_flags.system_key_combos,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TccOption {
    OpenAccessibility,
    OpenScreenRecording,
    Retry,
}

impl TccOption {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAccessibility => "open_accessibility",
            Self::OpenScreenRecording => "open_screen_recording",
            Self::Retry => "retry",
        }
    }
}

/// Maps to: CC TCC options memo in `ComputerUseTccPanel`.
pub fn computer_use_tcc_options(tcc_state: CuTccState) -> Vec<TccOption> {
    let mut options = Vec::new();
    if !tcc_state.accessibility {
        options.push(TccOption::OpenAccessibility);
    }
    if !tcc_state.screen_recording {
        options.push(TccOption::OpenScreenRecording);
    }
    options.push(TccOption::Retry);
    options
}

/// Maps to: CC TCC `execFileNoThrow('open', [...])` target URLs.
pub fn computer_use_tcc_open_url(option: TccOption) -> Option<&'static str> {
    match option {
        TccOption::OpenAccessibility => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        TccOption::OpenScreenRecording => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        }
        TccOption::Retry => None,
    }
}

/// Maps to: CC `ComputerUseTccPanel.onChange` `void execFileNoThrow('open',
/// [url], { useCwd: false })` (`:79-96`): the shared runner starts it at once
/// (piped output, the ten-minute timeout, reaped), and the dropped future is
/// CC's `void`.
fn open_computer_use_tcc_settings_no_throw(option: TccOption) {
    let Some(url) = computer_use_tcc_open_url(option) else {
        return;
    };
    let _ = crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
        "open",
        &[url],
        crate::utils::exec_file_no_throw::ExecFileWithCwdOptions::default(),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppListOption {
    AllowAll,
    Deny,
}

impl AppListOption {
    fn as_str(self) -> &'static str {
        match self {
            Self::AllowAll => "allow_all",
            Self::Deny => "deny",
        }
    }
}

#[derive(Default, Props)]
pub struct ComputerUseApprovalProps {
    pub request: Option<CuPermissionRequest>,
    pub on_done: Handler<CuPermissionResponse>,
}

/// Maps to: CC `ComputerUseApproval` dispatcher.
#[component]
pub fn ComputerUseApproval(
    props: &ComputerUseApprovalProps,
    _hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let request = props.request.clone().unwrap_or_default();
    let on_done = props.on_done.clone();
    if let Some(tcc_state) = request.tcc_state {
        return element! {
            ComputerUseTccPanel(
                tcc_state: tcc_state,
                on_done: on_done,
            )
        }
        .into_any();
    }

    element! {
        ComputerUseAppListPanel(
            request: request,
            on_done: on_done,
        )
    }
    .into_any()
}

#[derive(Default, Props)]
struct ComputerUseTccPanelProps {
    pub tcc_state: CuTccState,
    pub on_done: Handler<CuPermissionResponse>,
}

/// Maps to: CC `ComputerUseTccPanel`.
#[component]
fn ComputerUseTccPanel(
    props: &ComputerUseTccPanelProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let tcc_state = props.tcc_state;
    // `onDone` (deny-all) from the Dialog's `onCancel` (`:106`), the Select's
    // (`:127`) and "Try again": the handlers fill this slot, and the next
    // render answers, once per mount.
    let done = hooks.use_state(|| None::<()>);
    let mut reported = hooks.use_state(|| false);
    if done.get().is_some() && !reported.get() {
        reported.set(true);
        (props.on_done)(deny_all_computer_use_response());
    }
    let options = computer_use_tcc_options(tcc_state);

    element! {
        Dialog(
            title: "Computer Use needs macOS permissions".to_string(),
            on_cancel: move |_| answer_once(done, ()),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32, padding_top: 1u32, padding_bottom: 1u32, gap: 1u32) {
                View(flex_direction: FlexDirection::Column) {
                    Text(content: format!("Accessibility: {} {}", if tcc_state.accessibility { MAIN_SYMBOLS.tick } else { MAIN_SYMBOLS.cross }, if tcc_state.accessibility { "granted" } else { "not granted" }), wrap: TextWrap::Wrap)
                    Text(content: format!("Screen Recording: {} {}", if tcc_state.screen_recording { MAIN_SYMBOLS.tick } else { MAIN_SYMBOLS.cross }, if tcc_state.screen_recording { "granted" } else { "not granted" }), wrap: TextWrap::Wrap)
                }
                Text(
                    content: "Grant the missing permissions in System Settings, then select \"Try again\". macOS may require you to restart Claude Code after granting Screen Recording.".to_string(),
                    color: theme.inactive,
                    wrap: TextWrap::Wrap,
                )
                ComputerUseTccSelect(
                    options: options,
                    // CC `:77-103` `onChange`: the settings options open
                    // System Settings and keep the panel; "Try again"
                    // resolves deny-all.
                    on_change: move |option: TccOption| match option {
                        TccOption::Retry => answer_once(done, ()),
                        TccOption::OpenAccessibility | TccOption::OpenScreenRecording => {
                            open_computer_use_tcc_settings_no_throw(option);
                        }
                    },
                    on_cancel: move |_| answer_once(done, ()),
                )
            }
        }
    }
}

/// Fills the answer slot unless an earlier answer already did.
fn answer_once<T: Copy + Send + Sync + Unpin + 'static>(mut slot: State<Option<T>>, value: T) {
    if slot.get().is_none() {
        slot.set(Some(value));
    }
}

#[derive(Default, Props)]
struct ComputerUseTccSelectProps<'a> {
    options: Vec<TccOption>,
    /// CC `onChange(value)`.
    on_change: HandlerMut<'a, TccOption>,
    /// CC `onCancel`.
    on_cancel: HandlerMut<'a, ()>,
}

/// L1 (inline Select state carrier, PORTING.md): CC writes this Select inline
/// in the Dialog (`:127`); the port's Select only renders, and its state lives
/// here in its place, so its keys are read before the Dialog's `confirm:no`.
/// An accept and a cancel in one poll are reported in the order they arrived.
#[component]
fn ComputerUseTccSelect<'a>(
    props: &mut ComputerUseTccSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let select_options = tcc_select_options(&props.options);
    // CC `:127` `<Select options onChange onCancel>`: numbered, the default
    // five-row viewport.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: select_options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    // Both are taken every render; an accept that arrived after a cancel
    // comes on the next one, in CC's order.
    let accepted = events.take_accepted().and_then(|value| {
        props
            .options
            .iter()
            .copied()
            .find(|option| option.as_str() == value)
    });
    let cancelled = events.take_cancelled();
    if let Some(option) = accepted {
        (props.on_change)(option);
    }
    if cancelled {
        (props.on_cancel)(());
    }

    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: select_options,
            focused_index: navigation.focused_index().unwrap_or(0),
            visible_from_index: navigation.visible_from_index,
            visible_option_count: navigation.visible_option_count,
            selected_value: state.committed_value(),
        )
    }
}

/// Maps to: CC `ComputerUseTccPanel`'s options memo (`:59-74`).
fn tcc_select_options(options: &[TccOption]) -> Vec<SelectOptionData> {
    options
        .iter()
        .map(|option| SelectOptionData {
            label: match option {
                TccOption::OpenAccessibility => "Open System Settings → Accessibility".to_string(),
                TccOption::OpenScreenRecording => {
                    "Open System Settings → Screen Recording".to_string()
                }
                TccOption::Retry => "Try again".to_string(),
            },
            description: None,
            dim_description: true,
            value: option.as_str().to_string(),
            disabled: false,
            input: None,
        })
        .collect()
}

/// Maps to: CC `:181-185`, the deny option's label with "(esc)" bold.
fn app_list_option_labels() -> BTreeMap<String, Vec<StyledSegment>> {
    let mut esc = StyledSegment::new("(esc)");
    esc.styles.bold = Some(true);
    BTreeMap::from([(
        AppListOption::Deny.as_str().to_string(),
        vec![
            StyledSegment::new("Deny, and tell Claude what to do differently "),
            esc,
        ],
    )])
}

#[derive(Default, Props)]
struct ComputerUseAppListPanelProps {
    pub request: CuPermissionRequest,
    pub on_done: Handler<CuPermissionResponse>,
}

/// Maps to: CC `ComputerUseAppListPanel`.
#[component]
fn ComputerUseAppListPanel(
    props: &ComputerUseAppListPanelProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let request = props.request.clone();
    let checked = hooks.use_const({
        let request = request.clone();
        move || default_checked_bundle_ids(&request)
    });
    // `respond(allow)` (`:192-223`) from `onChange={v => respond(v ===
    // 'allow_all')}` and the Select's and the Dialog's `onCancel={() =>
    // respond(false)}` (`:228`, `:296`): the handlers fill this slot, and the
    // next render answers, once per mount.
    let answer = hooks.use_state(|| None::<bool>);
    let mut reported = hooks.use_state(|| false);
    if let Some(allow) = answer.get()
        && !reported.get()
    {
        reported.set(true);
        let now_ms = chrono::Utc::now().timestamp_millis();
        (props.on_done)(computer_use_approval_response(
            &request, &checked, allow, now_ms,
        ));
    }
    let requested_flag_keys = requested_flag_keys(request.requested_flags);
    let checked_count = checked.len();

    element! {
        Dialog(
            title: "Computer Use wants to control these apps".to_string(),
            on_cancel: move |_| answer_once(answer, false),
        ) {
            View(flex_direction: FlexDirection::Column, padding_left: 1u32, padding_right: 1u32, padding_top: 1u32, padding_bottom: 1u32, gap: 1u32) {
                // CC `:231` `request.reason ? <Text dimColor>…`: JS truthiness;
                // `dimColor` is the theme's inactive color.
                #(request.reason.as_ref().filter(|reason| !reason.is_empty()).map(|reason| element! {
                    Text(content: reason.clone(), color: theme.inactive, wrap: TextWrap::Wrap)
                }))
                View(flex_direction: FlexDirection::Column) {
                    #(request.apps.iter().map(|app| {
                        match &app.resolved {
                            None => element! {
                                Text(
                                    content: format!("  {} {} (not installed)", MAIN_SYMBOLS.circle, app.requested_name),
                                    color: theme.inactive,
                                    wrap: TextWrap::Wrap,
                                )
                            }.into_any(),
                            Some(resolved) if app.already_granted => element! {
                                Text(
                                    content: format!("  {} {} (already granted)", MAIN_SYMBOLS.tick, resolved.display_name),
                                    color: theme.inactive,
                                    wrap: TextWrap::Wrap,
                                )
                            }.into_any(),
                            Some(resolved) => {
                                let is_checked = checked.contains(&resolved.bundle_id);
                                let sentinel = get_sentinel_category(&resolved.bundle_id);
                                element! {
                                    View(flex_direction: FlexDirection::Column) {
                                        Text(
                                            content: format!("  {} {}", if is_checked { MAIN_SYMBOLS.circle_filled } else { MAIN_SYMBOLS.circle }, resolved.display_name),
                                            wrap: TextWrap::Wrap,
                                        )
                                        #(sentinel.map(|category| element! {
                                            Text(
                                                content: format!("    {} {}", MAIN_SYMBOLS.warning, category.warning_text()),
                                                weight: Weight::Bold,
                                                wrap: TextWrap::Wrap,
                                            )
                                        }))
                                    }
                                }.into_any()
                            }
                        }
                    }))
                }
                #(if requested_flag_keys.is_empty() {
                    None
                } else {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            Text(content: "Also requested:".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
                            #(requested_flag_keys.iter().map(|flag| element! {
                                Text(content: format!("  · {flag}"), color: theme.inactive, wrap: TextWrap::Wrap)
                            }))
                        }
                    })
                })
                #(if request.will_hide.is_empty() {
                    None
                } else {
                    Some(element! {
                        Text(
                            content: format!(
                                "{} other {} will be hidden while Claude works.",
                                request.will_hide.len(),
                                plural(request.will_hide.len(), "app"),
                            ),
                            color: theme.inactive,
                            wrap: TextWrap::Wrap,
                        )
                    })
                })
                ComputerUseAppListSelect(
                    checked_count: checked_count,
                    on_change: move |allow: bool| answer_once(answer, allow),
                    on_cancel: move |_| answer_once(answer, false),
                )
            }
        }
    }
}

#[derive(Default, Props)]
struct ComputerUseAppListSelectProps<'a> {
    /// The apps "Allow for this session" counts.
    checked_count: usize,
    /// CC `onChange={v => respond(v === 'allow_all')}`, as the allow.
    on_change: HandlerMut<'a, bool>,
    /// CC `onCancel`.
    on_cancel: HandlerMut<'a, ()>,
}

/// L1 (inline Select state carrier, PORTING.md): CC writes this Select inline
/// in the Dialog (`:293-297`); the port's Select only renders, and its state
/// lives here in its place, so its keys are read before the Dialog's
/// `confirm:no`. An accept and a cancel in one poll are reported in the order
/// they arrived.
#[component]
fn ComputerUseAppListSelect<'a>(
    props: &mut ComputerUseAppListSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:174-190`.
    let select_options = [AppListOption::AllowAll, AppListOption::Deny]
        .iter()
        .map(|option| SelectOptionData {
            label: match option {
                AppListOption::AllowAll => format!(
                    "Allow for this session ({} {})",
                    props.checked_count,
                    plural(props.checked_count, "app")
                ),
                AppListOption::Deny => {
                    "Deny, and tell Claude what to do differently (esc)".to_string()
                }
            },
            description: None,
            dim_description: true,
            value: option.as_str().to_string(),
            disabled: false,
            input: None,
        })
        .collect::<Vec<_>>();
    // CC `:293-297` `<Select options onChange onCancel>`: numbered, the
    // default five-row viewport.
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: select_options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: select_options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    // Both are taken every render; an accept that arrived after a cancel
    // comes on the next one, in CC's order.
    let accepted = events.take_accepted();
    let cancelled = events.take_cancelled();
    if let Some(value) = accepted {
        (props.on_change)(value == AppListOption::AllowAll.as_str());
    }
    if cancelled {
        (props.on_cancel)(());
    }

    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: select_options,
            option_labels: app_list_option_labels(),
            focused_index: navigation.focused_index().unwrap_or(0),
            visible_from_index: navigation.visible_from_index,
            visible_option_count: navigation.visible_option_count,
            selected_value: state.committed_value(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;

    fn app_request() -> CuPermissionRequest {
        CuPermissionRequest {
            request_id: "cu-1".to_string(),
            reason: Some("Need to inspect the terminal".to_string()),
            apps: vec![
                CuAppRequest {
                    requested_name: "Terminal".to_string(),
                    resolved: Some(CuResolvedApp {
                        bundle_id: "com.apple.Terminal".to_string(),
                        display_name: "Terminal".to_string(),
                    }),
                    already_granted: false,
                },
                CuAppRequest {
                    requested_name: "MissingApp".to_string(),
                    resolved: None,
                    already_granted: false,
                },
            ],
            requested_flags: CuGrantFlags {
                clipboard_read: true,
                clipboard_write: false,
                system_key_combos: true,
            },
            tcc_state: None,
            will_hide: vec![CuHiddenApp {
                bundle_id: "com.apple.TextEdit".to_string(),
                display_name: "TextEdit".to_string(),
            }],
        }
    }

    #[test]
    fn computer_use_sentinel_categories_match_official_sets() {
        assert_eq!(
            get_sentinel_category("com.apple.Terminal"),
            Some(SentinelCategory::Shell)
        );
        assert_eq!(
            get_sentinel_category("com.apple.finder"),
            Some(SentinelCategory::Filesystem)
        );
        assert_eq!(
            get_sentinel_category("com.apple.systempreferences"),
            Some(SentinelCategory::SystemSettings)
        );
        assert_eq!(get_sentinel_category("com.example.App"), None);
    }

    #[test]
    fn computer_use_approval_response_matches_official_allow_and_deny_shapes() {
        let request = app_request();
        let checked = default_checked_bundle_ids(&request);
        assert!(checked.contains("com.apple.Terminal"));

        let allowed = computer_use_approval_response(&request, &checked, true, 1234);
        assert_eq!(allowed.granted.len(), 1);
        assert_eq!(allowed.granted[0].bundle_id, "com.apple.Terminal");
        assert_eq!(allowed.denied.len(), 1);
        assert_eq!(allowed.denied[0].bundle_id, "MissingApp");
        assert_eq!(allowed.denied[0].reason, AppDenialReason::NotInstalled);
        assert!(allowed.flags.clipboard_read);
        assert!(allowed.flags.system_key_combos);

        let denied = computer_use_approval_response(&request, &checked, false, 1234);
        assert!(denied.granted.is_empty());
        assert!(denied.denied.is_empty());
        assert_eq!(denied.flags, DEFAULT_GRANT_FLAGS);
    }

    #[test]
    fn computer_use_tcc_options_and_urls_match_official_panel() {
        let options = computer_use_tcc_options(CuTccState {
            accessibility: false,
            screen_recording: true,
        });
        assert_eq!(
            options,
            vec![TccOption::OpenAccessibility, TccOption::Retry]
        );
        assert_eq!(
            computer_use_tcc_open_url(TccOption::OpenAccessibility),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        );
        assert_eq!(computer_use_tcc_open_url(TccOption::Retry), None);
    }

    fn store() -> crate::state::store::AppStore {
        crate::state::store::AppStore::new(Default::default(), None)
    }

    #[test]
    fn computer_use_approval_renders_official_app_list_copy() {
        let text = element! {
            ContextProvider(value: Context::owned(store())) {
            ContextProvider(value: Context::owned(*theme::current())) {
                ComputerUseApproval(request: Some(app_request()))
            }
            }
        }
        .render(Some(120))
        .to_string();

        assert!(
            text.contains("Computer Use wants to control these apps"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Need to inspect the terminal"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Terminal"), "canvas=\n{text}");
        assert!(
            text.contains("equivalent to shell access"),
            "canvas=\n{text}"
        );
        assert!(text.contains("MissingApp"), "canvas=\n{text}");
        assert!(text.contains("clipboardRead"), "canvas=\n{text}");
        assert!(text.contains("systemKeyCombos"), "canvas=\n{text}");
        assert!(
            text.contains("1 other app will be hidden"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn computer_use_approval_renders_official_tcc_copy() {
        let request = CuPermissionRequest {
            tcc_state: Some(CuTccState {
                accessibility: false,
                screen_recording: false,
            }),
            ..CuPermissionRequest::default()
        };
        let text = element! {
            ContextProvider(value: Context::owned(store())) {
            ContextProvider(value: Context::owned(*theme::current())) {
                ComputerUseApproval(request: Some(request))
            }
            }
        }
        .render(Some(120))
        .to_string();

        assert!(
            text.contains("Computer Use needs macOS permissions"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Accessibility:"), "canvas=\n{text}");
        assert!(text.contains("Screen Recording:"), "canvas=\n{text}");
        assert!(
            text.contains("Open System Settings → Accessibility"),
            "canvas=\n{text}"
        );
        assert!(text.contains("Try again"), "canvas=\n{text}");
    }

    /// CC `:181-185`: the deny option's "(esc)" is bold, the rest plain.
    #[test]
    fn the_deny_option_bolds_esc() {
        let labels = app_list_option_labels();
        let spans = labels
            .get("deny")
            .expect("the deny label")
            .iter()
            .map(|segment| (segment.text.clone(), segment.styles.bold == Some(true)))
            .collect::<Vec<_>>();
        assert_eq!(
            spans,
            vec![
                (
                    "Deny, and tell Claude what to do differently ".to_string(),
                    false
                ),
                ("(esc)".to_string(), true),
            ]
        );
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    #[derive(Default, Props)]
    struct ComputerUseHarnessProps {
        request: Option<CuPermissionRequest>,
        /// Unbinds Esc in the Select context.
        unbind_select_escape: bool,
    }

    /// Shows every answer `on_done` received (`granted=[…] denied=[…]`) and
    /// the store's overlays, so a test can wait for the frame that carries
    /// them.
    #[component]
    fn ComputerUseHarness(
        props: &ComputerUseHarnessProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_const(store);
        let unbind_select_escape = props.unbind_select_escape;
        let runtime = hooks.use_const(|| {
            let mut bindings = crate::keybindings::default_bindings::default_bindings();
            if unbind_select_escape {
                bindings.push(crate::keybindings::types::ParsedBinding {
                    chord: crate::keybindings::parser::parse_chord("escape"),
                    action: None,
                    context: crate::keybindings::types::ContextName::Select,
                });
            }
            crate::keybindings::keybinding_context::KeybindingRuntime::new(bindings)
        });
        let calls = hooks.use_state(Vec::<String>::new);
        let overlays = {
            let mut overlays = store
                .get()
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>();
            overlays.sort();
            overlays.join(",")
        };
        let shown = format!("overlays=[{overlays}] calls=[{}]", calls.read().join(","));
        element! {
            ContextProvider(value: Context::owned(store.clone())) {
                ContextProvider(value: Context::owned(runtime.clone())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        View(flex_direction: FlexDirection::Column) {
                            ComputerUseApproval(
                                request: props.request.clone(),
                                on_done: move |response: CuPermissionResponse| {
                                    let shown = format!(
                                        "granted={:?} denied={:?}",
                                        response.granted.iter().map(|grant| grant.bundle_id.clone()).collect::<Vec<_>>(),
                                        response.denied.iter().map(|denial| denial.bundle_id.clone()).collect::<Vec<_>>(),
                                    );
                                    let mut calls = calls;
                                    calls.write().push(shown);
                                },
                            )
                            Text(content: shown)
                        }
                    }
                }
            }
        }
    }

    /// The harness's last frame once `batches` have been played.
    fn answer(request: CuPermissionRequest, batches: Vec<KeyBatch>) -> String {
        answer_with(request, false, batches)
    }

    fn answer_with(
        request: CuPermissionRequest,
        unbind_select_escape: bool,
        batches: Vec<KeyBatch>,
    ) -> String {
        let played = play_keys(
            element!(ComputerUseHarness(request: Some(request), unbind_select_escape)).into_any(),
            (120, 40),
            batches,
        );
        played.frames.last().expect("a frame").to_string()
    }

    /// The overlay is up: the panel is ready for keys.
    fn ready(keys: Vec<TerminalEvent>) -> KeyBatch {
        KeyBatch::after("overlays=[select]", keys)
    }

    const DENY_ALL: &str = "granted=[] denied=[]";

    /// CC `:226-299`: the app list's shared Select — numbered, under the
    /// `select` overlay. 1 allows for the session (the resolved app granted,
    /// the missing one denied as not installed); Up wraps to Deny, which
    /// denies all; Esc (the Select's cancel) denies all.
    #[test]
    fn the_app_list_answers_through_the_shared_select() {
        let first = answer(app_request(), vec![ready(Vec::new())]);
        assert!(
            first.contains("❯ 1. Allow for this session (1 app)")
                && first.contains("2. Deny, and tell Claude what to do differently (esc)"),
            "frame=\n{first}"
        );
        assert!(
            first.contains("overlays=[select] calls=[]"),
            "frame=\n{first}"
        );
        let allow = answer(app_request(), vec![ready(vec![key(KeyCode::Char('1'))])]);
        assert!(
            allow.contains("calls=[granted=[\"com.apple.Terminal\"] denied=[\"MissingApp\"]]"),
            "frame=\n{allow}"
        );
        let deny = answer(
            app_request(),
            vec![
                ready(vec![key(KeyCode::Up)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            deny.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{deny}"
        );
        let esc = answer(app_request(), vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(
            esc.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{esc}"
        );
    }

    /// CC `:106-127`: the TCC panel's shared Select. With both permissions
    /// missing its options are numbered 1-3; "Try again" (3) and Esc each
    /// resolve deny-all once. (The settings options run `open`, which no
    /// test runs.)
    #[test]
    fn the_tcc_panel_answers_through_the_shared_select() {
        let tcc = || CuPermissionRequest {
            tcc_state: Some(CuTccState {
                accessibility: false,
                screen_recording: false,
            }),
            ..CuPermissionRequest::default()
        };
        let first = answer(tcc(), vec![ready(Vec::new())]);
        for line in [
            "❯ 1. Open System Settings → Accessibility",
            "2. Open System Settings → Screen Recording",
            "3. Try again",
        ] {
            assert!(first.contains(line), "{line}\nframe=\n{first}");
        }
        let retry = answer(tcc(), vec![ready(vec![key(KeyCode::Char('3'))])]);
        assert!(
            retry.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{retry}"
        );
        let esc = answer(tcc(), vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(
            esc.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{esc}"
        );
        // The Dialog's `onCancel={onDone}` (`:106`), through `confirm:no`.
        let n = answer(tcc(), vec![ready(vec![key(KeyCode::Char('n'))])]);
        assert!(n.contains(&format!("calls=[{DENY_ALL}]")), "frame=\n{n}");
    }

    /// CC: the Select is the Dialog's child, so its listener registers first
    /// (`use-input.ts:83-84`); with Esc unbound in the Select context, that
    /// unbound match stops Esc (`useKeybinding.ts:182-186`) before the
    /// Dialog's `confirm:no`, and nothing answers. `n` still reaches the
    /// Dialog, which denies all; so does 2, the Deny option.
    #[test]
    fn the_app_list_select_sees_keys_before_the_dialog() {
        let esc = answer_with(app_request(), true, vec![ready(vec![key(KeyCode::Esc)])]);
        assert!(esc.contains("calls=[]"), "frame=\n{esc}");
        let n = answer_with(
            app_request(),
            true,
            vec![ready(vec![key(KeyCode::Char('n'))])],
        );
        assert!(n.contains(&format!("calls=[{DENY_ALL}]")), "frame=\n{n}");
        let two = answer(app_request(), vec![ready(vec![key(KeyCode::Char('2'))])]);
        assert!(
            two.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{two}"
        );
    }

    /// One answer per mount, the first key to arrive giving it, as CC's
    /// settled promise ignores a later `onDone` (`wrapper.tsx:385-391`): Esc
    /// and `n` in one read deny once, and a later Enter adds nothing; Esc
    /// then Enter in one read deny; an Enter on Allow then an Esc allow.
    #[test]
    fn the_app_list_answers_once_for_keys_in_one_read() {
        let twice = answer(
            app_request(),
            vec![
                ready(vec![key(KeyCode::Esc), key(KeyCode::Char('n'))]),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
            ],
        );
        assert!(
            twice.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{twice}"
        );
        let denied = answer(
            app_request(),
            vec![ready(vec![key(KeyCode::Esc), key(KeyCode::Enter)])],
        );
        assert!(
            denied.contains(&format!("calls=[{DENY_ALL}]")),
            "frame=\n{denied}"
        );
        let allowed = answer(
            app_request(),
            vec![ready(vec![key(KeyCode::Enter), key(KeyCode::Esc)])],
        );
        assert!(
            allowed.contains("calls=[granted=[\"com.apple.Terminal\"] denied=[\"MissingApp\"]]"),
            "frame=\n{allowed}"
        );
    }
}
