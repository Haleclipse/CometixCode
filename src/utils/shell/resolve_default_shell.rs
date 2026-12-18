//! Maps to: CC `utils/shell/resolveDefaultShell.ts`.

/// Maps to: CC `resolveDefaultShell()` (`resolveDefaultShell.ts:12-14`): the
/// shell for input-box `!` commands, `settings.defaultShell` else `'bash'` —
/// no platform default, so Windows is not flipped to PowerShell. The settings
/// schema's enum makes the value `'bash' | 'powershell'`.
pub fn resolve_default_shell() -> String {
    crate::utils::settings::get_initial_settings()
        .default_shell
        .unwrap_or_else(|| "bash".to_string())
}
