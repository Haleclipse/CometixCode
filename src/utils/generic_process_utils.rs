//! Maps to: CC `utils/genericProcessUtils.ts`, for `isProcessRunning` and
//! `getAncestorPidsAsync`. `pidLock.ts` has an `isProcessRunning` of its own
//! (`native_installer/pid_lock.rs`); the command-line and child-process
//! helpers have no caller here yet.

use crate::utils::exec_file_no_throw::{
    ExecFileWithCwdOptions, exec_file_no_throw_with_cwd_options,
};
use crate::utils::string_utils::{JsTrim, js_parse_int};

/// Maps to: CC `genericProcessUtils.ts:20-28` `isProcessRunning`:
/// `process.kill(pid, 0)` not throwing, never for pid 0 or 1. A pid that is
/// not an int32 makes `process.kill` throw.
pub fn is_process_running(pid: f64) -> bool {
    if pid <= 1.0 {
        return false;
    }
    if pid.fract() != 0.0 || pid > f64::from(i32::MAX) {
        return false;
    }
    crate::utils::native_installer::pid_lock::is_process_running_platform(pid as i32)
}

/// Node `process.ppid`.
#[cfg(unix)]
pub(crate) fn parent_pid() -> u32 {
    std::os::unix::process::parent_id()
}

/// Node `process.ppid`, from a snapshot of the processes as libuv's
/// `uv_os_getppid`; 0 where this one is not in it.
#[cfg(windows)]
pub(crate) fn parent_pid() -> u32 {
    use std::ffi::c_void;
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        priority: i32,
        flags: u32,
        file: [u16; 260],
    }
    const TH32CS_SNAPPROCESS: u32 = 0x0002;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut ProcessEntry) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let own = std::process::id();
    let mut parent = 0;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        // INVALID_HANDLE_VALUE.
        if snapshot as isize == -1 {
            return parent;
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut found = Process32FirstW(snapshot, &mut entry) != 0;
        while found {
            if entry.process_id == own {
                parent = entry.parent_process_id;
                break;
            }
            found = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    parent
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn parent_pid() -> u32 {
    0
}

/// Maps to: CC `utils/genericProcessUtils.ts:36-86` `getAncestorPidsAsync` —
/// the parent of `pid`, its parent and so on, at most `max_depth` of them,
/// found by one shell script that walks the process tree.
///
/// The Windows script is CC's, and does not do that: `$pid` is PowerShell's
/// own, read-only, so it stays where it is and answers with itself.
pub(crate) async fn get_ancestor_pids_async(pid: u32, max_depth: u32) -> Vec<i64> {
    let timeout = std::time::Duration::from_millis(3000);
    let options = ExecFileWithCwdOptions {
        timeout,
        ..Default::default()
    };
    let (result, separator) = if cfg!(windows) {
        let script = format!(
            "$pid = {pid}
      $ancestors = @()
      for ($i = 0; $i -lt {max_depth}; $i++) {{
        $proc = Get-CimInstance Win32_Process -Filter \"ProcessId=$pid\" -ErrorAction SilentlyContinue
        if (-not $proc -or -not $proc.ParentProcessId -or $proc.ParentProcessId -eq 0) {{ break }}
        $pid = $proc.ParentProcessId
        $ancestors += $pid
      }}
      $ancestors -join ','"
        );
        let args = ["-NoProfile", "-Command", script.as_str()];
        (
            exec_file_no_throw_with_cwd_options("powershell.exe", &args, options).await,
            ',',
        )
    } else {
        let script = format!(
            "pid={pid}; for i in $(seq 1 {max_depth}); do ppid=$(ps -o ppid= -p $pid 2>/dev/null | tr -d ' '); if [ -z \"$ppid\" ] || [ \"$ppid\" = \"0\" ] || [ \"$ppid\" = \"1\" ]; then break; fi; echo $ppid; pid=$ppid; done"
        );
        (
            exec_file_no_throw_with_cwd_options("sh", &["-c", script.as_str()], options).await,
            '\n',
        )
    };
    if result.code != 0 {
        return Vec::new();
    }
    result
        .stdout
        .js_trim()
        .split(separator)
        .map(|pid| js_parse_int(pid, Some(10)))
        .filter(|pid| !pid.is_nan())
        .map(|pid| pid as i64)
        .collect()
}
