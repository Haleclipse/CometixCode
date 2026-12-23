//! Maps to: CC `utils/renderOptions.ts`. `getBaseRenderOptions` (`:68-77`),
//! which hands the stream to Ink, has no counterpart: the render loop reads
//! the process's stdin.

/// Maps to: CC `renderOptions.ts:15-60` `getStdinOverride`: with stdin a
/// pipe, the interface still takes its keys from the terminal.
///
/// L1: CC gives Ink a stream over `/dev/tty` and leaves fd 0 alone. iocraft
/// and crossterm read the process's stdin, so the terminal takes its place on
/// fd 0. Called once, after the pipe has been read
/// ([`crate::main::get_input_prompt`]) and before anything renders.
pub fn get_stdin_override() {
    use std::io::IsTerminal as _;
    // No override needed if stdin is already a TTY
    if std::io::stdin().is_terminal() {
        return;
    }
    // Skip in CI environments
    if crate::utils::env_utils::is_env_truthy(crate::utils::process_env::var("CI").as_deref()) {
        return;
    }
    // Skip if running MCP (input hijacking breaks MCP)
    if std::env::args_os().any(|arg| arg == "mcp") {
        return;
    }
    // No /dev/tty on Windows
    #[cfg(unix)]
    if let Err(error) = put_terminal_on_stdin() {
        crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    }
}

/// The terminal is stdout's, which an interactive launch has: a shell's is
/// open for reading too, and serves here as the one an ordinary launch
/// inherits on fd 0. Only one that cannot be read gives way to `/dev/tty`,
/// which macOS cannot wait on with kqueue, as crossterm's event source does.
#[cfg(unix)]
fn put_terminal_on_stdin() -> std::io::Result<()> {
    use std::io::IsTerminal as _;
    use std::os::fd::AsRawFd as _;
    // SAFETY: `F_GETFL` only reads the descriptor's status flags.
    let flags = unsafe { libc::fcntl(libc::STDOUT_FILENO, libc::F_GETFL) };
    let terminal;
    let source =
        if std::io::stdout().is_terminal() && flags >= 0 && flags & libc::O_ACCMODE == libc::O_RDWR
        {
            libc::STDOUT_FILENO
        } else {
            terminal = std::fs::File::open("/dev/tty")?;
            terminal.as_raw_fd()
        };
    // SAFETY: `source` is open; `dup2` closes what fd 0 was.
    if unsafe { libc::dup2(source, libc::STDIN_FILENO) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
