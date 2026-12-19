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
use crate::constants::figures;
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
                    Text(content: format!("Accessibility: {} {}", if tcc_state.accessibility { figures::get().tick } else { figures::get().cross }, if tcc_state.accessibility { "granted" } else { "not granted" }), wrap: TextWrap::Wrap)
                    Text(content: format!("Screen Recording: {} {}", if tcc_state.screen_recording { figures::get().tick } else { figures::get().cross }, if tcc_state.screen_recording { "granted" } else { "not granted" }), wrap: TextWrap::Wrap)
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
                                    content: format!("  {} {} (not installed)", figures::get().circle, app.requested_name),
                                    color: theme.inactive,
                                    wrap: TextWrap::Wrap,
                                )
                            }.into_any(),
                            Some(resolved) if app.already_granted => element! {
                                Text(
                                    content: format!("  {} {} (already granted)", figures::get().tick, resolved.display_name),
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
                                            content: format!("  {} {}", if is_checked { figures::get().circle_filled } else { figures::get().circle }, resolved.display_name),
                                            wrap: TextWrap::Wrap,
                                        )
                                        #(sentinel.map(|category| element! {
                                            Text(
                                                content: format!("    {} {}", figures::get().warning, category.warning_text()),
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
