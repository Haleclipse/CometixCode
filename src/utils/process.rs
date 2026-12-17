//! Maps to: CC `utils/process.ts`.
//!
//! Only `peekForStdinData` (`:45-68`) is ported so far.
//! `registerProcessOutputErrorHandlers` (`:1-15`), `writeToStdout` /
//! `writeToStderr` (`:17-34`) and `exitWithError` (`:36-43`) are not.
//! [`ProcessStdin`] is Rust-only: how the threads that stand for Node's
//! `process.stdin` read fd 0.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// Fd 0 read as libuv reads `process.stdin` (Rust-only). `O_NONBLOCK` belongs
/// to the open file, so a Node parent that touched its own stdin and passed
/// it on with `stdio: 'inherit'` leaves fd 0 non-blocking; a read that then
/// finds it empty fails with `WouldBlock`, where libuv polls and reads
/// again. So does this. It holds the process-wide `Stdin` lock while alive.
pub struct ProcessStdin(std::io::StdinLock<'static>);

impl ProcessStdin {
    pub fn lock() -> Self {
        Self(std::io::stdin().lock())
    }
}

impl std::io::Read for ProcessStdin {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        loop {
            match self.0.read(buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut descriptor = libc::pollfd {
                        fd: libc::STDIN_FILENO,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: one valid `pollfd`, alive for the whole call.
                    if unsafe { libc::poll(&mut descriptor, 1, -1) } < 0 {
                        let poll_error = std::io::Error::last_os_error();
                        if poll_error.kind() != std::io::ErrorKind::Interrupted {
                            return Err(poll_error);
                        }
                    } else if descriptor.revents & (libc::POLLNVAL | libc::POLLERR) != 0 {
                        // A descriptor poll cannot wait on would spin here.
                        return Err(error);
                    }
                }
                result => return result,
            }
        }
        #[cfg(not(unix))]
        self.0.read(buffer)
    }
}

/// Maps to: CC `utils/process.ts:45-68#peekForStdinData`.
///
/// Wait for a stdin-like stream to close, but give up after `timeout` if no
/// data ever arrives. The first chunk cancels the timeout; after that it
/// waits for the end unconditionally. Returns `true` on timeout, `false` on
/// end.
///
/// The stream is the chunk channel of a thread reading it: each chunk is a
/// Node `data` event, and the sender dropping is `end`. CC's caller attaches
/// its own `data` listener beside this one and removes it once this settles;
/// a channel has one consumer, so the chunks reach the caller's `on_data`
/// through here instead, and none after it returns.
pub fn peek_for_stdin_data(
    stream: &Receiver<Vec<u8>>,
    timeout: Duration,
    mut on_data: impl FnMut(Vec<u8>),
) -> bool {
    match stream.recv_timeout(timeout) {
        Ok(chunk) => on_data(chunk),
        Err(RecvTimeoutError::Disconnected) => return false,
        Err(RecvTimeoutError::Timeout) => return true,
    }
    while let Ok(chunk) = stream.recv() {
        on_data(chunk);
    }
    false
}
