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
/// again. So does this.
pub struct ProcessStdin<R = std::io::StdinLock<'static>> {
    reader: R,
    #[cfg(unix)]
    fd: std::os::fd::RawFd,
}

impl ProcessStdin {
    /// Holds the process-wide `Stdin` lock while alive.
    pub fn lock() -> Self {
        Self {
            reader: std::io::stdin().lock(),
            #[cfg(unix)]
            fd: libc::STDIN_FILENO,
        }
    }
}

#[cfg(unix)]
impl ProcessStdin<std::fs::File> {
    /// What fd 0 is now, on a descriptor of its own: a thread may go on
    /// reading it after fd 0 became the terminal
    /// ([`crate::utils::render_options::get_stdin_override`]).
    pub fn duplicate() -> std::io::Result<Self> {
        use std::os::fd::{AsFd as _, AsRawFd as _};
        let file = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        Ok(Self {
            fd: file.as_raw_fd(),
            reader: file,
        })
    }
}

impl<R: std::io::Read> std::io::Read for ProcessStdin<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        loop {
            match self.reader.read(buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut descriptor = libc::pollfd {
                        fd: self.fd,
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
        self.reader.read(buffer)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn peek(stream: &Receiver<Vec<u8>>, timeout: Duration) -> (bool, Vec<u8>) {
        let mut data = Vec::new();
        let timed_out = peek_for_stdin_data(stream, timeout, |chunk| data.extend(chunk));
        (timed_out, data)
    }

    /// CC `utils/process.ts:45-68`: data then end settles `false` with every
    /// chunk; an end with no data settles `false` too.
    #[test]
    fn data_or_end_settles_false() {
        let (send, stream) = std::sync::mpsc::channel();
        send.send(b"ab".to_vec()).unwrap();
        send.send(b"cd".to_vec()).unwrap();
        drop(send);
        assert_eq!(peek(&stream, Duration::ZERO), (false, b"abcd".to_vec()));

        let (send, stream) = std::sync::mpsc::channel::<Vec<u8>>();
        drop(send);
        assert_eq!(peek(&stream, Duration::ZERO), (false, Vec::new()));
    }

    /// Neither data nor the end before the timeout: `true`, nothing read.
    #[test]
    fn silence_times_out() {
        let (_send, stream) = std::sync::mpsc::channel::<Vec<u8>>();
        assert_eq!(peek(&stream, Duration::ZERO), (true, Vec::new()));
    }

    /// The first chunk cancels the timeout: later chunks, sent only once the
    /// first has been taken, still arrive, and the end settles `false`.
    #[test]
    fn the_first_chunk_cancels_the_timeout() {
        let (send, stream) = std::sync::mpsc::channel();
        let (taken, wait_taken) = std::sync::mpsc::channel::<()>();
        send.send(b"first".to_vec()).unwrap();
        let later = send.clone();
        drop(send);
        let producer = std::thread::spawn(move || {
            wait_taken.recv().unwrap();
            later.send(b"-second".to_vec()).unwrap();
        });
        let mut data = Vec::new();
        let timed_out = peek_for_stdin_data(&stream, Duration::ZERO, |chunk| {
            data.extend(chunk);
            let _ = taken.send(());
        });
        producer.join().unwrap();
        assert!(!timed_out);
        assert_eq!(data, b"first-second");
    }
}
