//! Maps to: CC `utils/modifiers.ts`, and the native module it loads
//! (`modifiers-napi`): which modifier keys are down right now, asked of macOS
//! where the terminal does not say. Always none elsewhere.

/// Maps to: CC `ModifierKey` (`:1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierKey {
    Shift,
    Command,
    Control,
    Option,
}

/// Maps to: CC `prewarmModifiers` (`:9-22`): loads the native side ahead of
/// its first use, off this thread. It asks once too: the first answer takes
/// some 0.2 s, long enough for Shift to be up again, the later ones
/// microseconds.
pub fn prewarm_modifiers() {
    #[cfg(target_os = "macos")]
    {
        static PREWARM: std::sync::Once = std::sync::Once::new();
        PREWARM.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("cometix-prewarm-modifiers".into())
                .spawn(native::pressed_flags);
        });
    }
}

/// Maps to: CC `isModifierPressed` (`:27-36`).
pub fn is_modifier_pressed(modifier: ModifierKey) -> bool {
    #[cfg(target_os = "macos")]
    {
        native::pressed_flags() & native::flag_mask(modifier) != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = modifier;
        false
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::ModifierKey;
    use std::sync::OnceLock;

    /// `CGEventFlags CGEventSourceFlagsState(CGEventSourceStateID stateID)`
    /// (CoreGraphics, `CGEventSource.h`). It needs no permission.
    type FlagsState = unsafe extern "C" fn(state_id: i32) -> u64;

    const CORE_GRAPHICS: &std::ffi::CStr =
        c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics";

    /// `kCGEventSourceStateCombinedSessionState`.
    const COMBINED_SESSION_STATE: i32 = 0;

    /// The function, from a framework opened on first use as CC's module is:
    /// only Apple Terminal needs it.
    pub(super) fn flags_state() -> Option<FlagsState> {
        static FLAGS_STATE: OnceLock<Option<FlagsState>> = OnceLock::new();
        *FLAGS_STATE.get_or_init(|| {
            // SAFETY: both strings are NUL-terminated, and the framework
            // stays open for the life of the process.
            let symbol = unsafe {
                let framework = libc::dlopen(CORE_GRAPHICS.as_ptr(), libc::RTLD_LAZY);
                if framework.is_null() {
                    return None;
                }
                libc::dlsym(framework, c"CGEventSourceFlagsState".as_ptr())
            };
            // SAFETY: a non-null symbol of that name has the type above.
            (!symbol.is_null())
                .then(|| unsafe { std::mem::transmute::<*mut libc::c_void, FlagsState>(symbol) })
        })
    }

    pub(super) fn pressed_flags() -> u64 {
        // SAFETY: it takes a plain state id and touches nothing of ours.
        flags_state().map_or(0, |flags_state| unsafe {
            flags_state(COMBINED_SESSION_STATE)
        })
    }

    /// `kCGEventFlagMaskShift` and its like (`CGEventTypes.h`).
    pub(super) fn flag_mask(modifier: ModifierKey) -> u64 {
        match modifier {
            ModifierKey::Shift => 0x0002_0000,
            ModifierKey::Control => 0x0004_0000,
            ModifierKey::Option => 0x0008_0000,
            ModifierKey::Command => 0x0010_0000,
        }
    }
}
