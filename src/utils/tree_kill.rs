//! Maps to: npm `tree-kill` 1.2.2 (`node_modules/tree-kill/index.js`, the
//! dependency `../rebuild` consumes, not a CC source file — same
//! classification as `utils/ignore` and `utils/chokidar`). CC calls it from
//! `utils/ShellCommand.ts:337-343` (`#doKill`: `treeKill(pid, 'SIGKILL')`).
//!
//! The port keeps the module's two halves: [`build_process_tree`] is
//! `buildProcessTree`, the root and every descendant it has at that moment,
//! and [`kill_all`] is `killAll`, which takes the pids in `Object.keys(tree)`
//! order (ascending, as pid keys are array indices) and signals each one's
//! children before the pid itself, every pid once. Windows is the module's
//! `exec('taskkill /pid ' + pid + ' /T /F')`, started and not waited for.
//!
//! Deliberate deviations:
//!
//! - Listing. tree-kill spawns a lister per pid — `pgrep -P <pid>` on darwin,
//!   `ps -o pid --no-headers --ppid <pid>` elsewhere — and kills from its
//!   callback, some event-loop turns later. Callers here signal before they
//!   return, so that exit cleanup ends with every process signalled, and a
//!   spawned lister would block the calling thread (about 150 ms for one `ps`
//!   on macOS). macOS asks the kernel what `pgrep -P` asks it
//!   (`proc_listchildpids`); other Unix systems read one `ps -A -o pid= -o
//!   ppid=` snapshot and take each pid's children from it. Each column has
//!   its own `-o`: procps and BusyBox read everything after `=` as the header.
//! - Errors. `killPid` ignores `ESRCH` and throws anything else, which ends
//!   `killAll` early; here every pid is signalled and errors are ignored. A
//!   lister that fails leaves the root alone in the tree, as a lister's
//!   non-zero exit does in `buildProcessTree`.

/// tree-kill's `tree`: each pid found, with the children listed for it.
#[cfg(any(unix, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessTree {
    root: u32,
    nodes: Vec<(u32, Vec<u32>)>,
}

#[cfg(any(unix, test))]
impl ProcessTree {
    /// The pid the tree was built from.
    pub fn root(&self) -> u32 {
        self.root
    }
}

/// Maps to: tree-kill's default export, `treeKill(pid, signal)`
/// (`index.js:7-51`): [`build_process_tree`] then [`kill_all`]; on Windows
/// `taskkill /T /F` (`:29`), which ignores `signal`.
pub fn tree_kill(pid: u32, signal: i32) {
    #[cfg(unix)]
    kill_all(&build_process_tree(pid), signal);
    #[cfg(windows)]
    {
        let _ = signal;
        let mut command = std::process::Command::new("taskkill");
        crate::utils::subprocess_env::apply_process_env_std(&mut command);
        let _ = command
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// Maps to: tree-kill `buildProcessTree` (`index.js:89-118`) with the
/// platform's lister (`:31-33`, `:43-45`; see the module docs).
#[cfg(unix)]
pub fn build_process_tree(pid: u32) -> ProcessTree {
    #[cfg(target_os = "macos")]
    {
        build_process_tree_with(pid, child_pids)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let parents = process_parents();
        build_process_tree_with(pid, |parent| children_in(&parents, parent))
    }
}

/// `buildProcessTree`'s walk: every listed child joins the tree and is
/// listed in turn. A pid already in the tree is not added again, which only
/// a lister reporting a cycle would cause.
#[cfg(any(unix, test))]
fn build_process_tree_with(
    root: u32,
    mut list_children: impl FnMut(u32) -> Vec<u32>,
) -> ProcessTree {
    let mut nodes: Vec<(u32, Vec<u32>)> = vec![(root, Vec::new())];
    let mut index = 0;
    while index < nodes.len() {
        let parent = nodes[index].0;
        let mut children = Vec::new();
        for pid in list_children(parent) {
            if pid != parent && !nodes.iter().any(|(known, _)| *known == pid) {
                nodes.push((pid, Vec::new()));
                children.push(pid);
            }
        }
        nodes[index].1 = children;
        index += 1;
    }
    ProcessTree { root, nodes }
}

/// Maps to: tree-kill `killAll` (`index.js:53-78`) and `killPid`
/// (`:80-87`, `process.kill(pid, signal)`), in [`kill_order`].
#[cfg(unix)]
pub fn kill_all(tree: &ProcessTree, signal: i32) {
    for pid in kill_order(tree) {
        // SAFETY: `kill` only sends a signal; a pid that is gone is ESRCH.
        unsafe {
            libc::kill(pid as libc::pid_t, signal);
        }
    }
}

/// `killAll`'s order: the pids in ascending order (`Object.keys(tree)`),
/// each one's children before the pid itself, every pid once (`killed`).
#[cfg(any(unix, test))]
fn kill_order(tree: &ProcessTree) -> Vec<u32> {
    let mut nodes: Vec<&(u32, Vec<u32>)> = tree.nodes.iter().collect();
    nodes.sort_by_key(|(pid, _)| *pid);
    let mut killed = Vec::new();
    for (pid, children) in nodes {
        for child in children {
            if !killed.contains(child) {
                killed.push(*child);
            }
        }
        if !killed.contains(pid) {
            killed.push(*pid);
        }
    }
    killed
}

/// `pgrep -P <parent>` (tree-kill's darwin lister), answered by the kernel.
/// The call fills at most the buffer and returns how many pids it wrote, so
/// a full buffer is retried larger.
#[cfg(target_os = "macos")]
fn child_pids(parent: u32) -> Vec<u32> {
    let Ok(parent) = libc::pid_t::try_from(parent) else {
        return Vec::new();
    };
    let mut capacity = 64usize;
    loop {
        let mut buffer: Vec<libc::pid_t> = vec![0; capacity];
        let Ok(size) = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()) else {
            return Vec::new();
        };
        // SAFETY: `buffer` holds `capacity` pids, which is `size` bytes.
        let count = unsafe { libc::proc_listchildpids(parent, buffer.as_mut_ptr().cast(), size) };
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        if count < capacity {
            buffer.truncate(count);
            return buffer
                .into_iter()
                .filter_map(|pid| u32::try_from(pid).ok())
                .filter(|pid| *pid != 0)
                .collect();
        }
        capacity *= 4;
    }
}

/// Every process's `(pid, ppid)` from one `ps -A -o pid= -o ppid=`, empty
/// when `ps` cannot run.
#[cfg(any(all(unix, not(target_os = "macos")), all(test, unix)))]
fn process_parents() -> Vec<(u32, u32)> {
    let mut command = std::process::Command::new("ps");
    // tree-kill's `spawn('ps' | 'pgrep')` inherits `process.env`; the carrier
    // is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    let Ok(output) = command
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect()
}

/// The pids whose parent is `parent` in a `(pid, ppid)` table.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn children_in(parents: &[(u32, u32)], parent: u32) -> Vec<u32> {
    parents
        .iter()
        .filter(|(_, ppid)| *ppid == parent)
        .map(|(pid, _)| *pid)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_from(root: u32, parents: &[(u32, u32)]) -> ProcessTree {
        build_process_tree_with(root, |parent| children_in(parents, parent))
    }

    #[test]
    fn the_kill_order_is_children_before_each_parent_in_ascending_pid_order() {
        // 10 → 11, 12; 11 → 13; 99 is no descendant.
        let parents = [(11, 10), (12, 10), (13, 11), (99, 1), (10, 1)];
        assert_eq!(kill_order(&tree_from(10, &parents)), [11, 12, 10, 13]);
        // `Object.keys` takes pid keys in ascending order, so a lower pid
        // deeper in the tree goes first.
        let wrapped = [(20, 10), (30, 10), (5, 20)];
        assert_eq!(kill_order(&tree_from(10, &wrapped)), [5, 20, 30, 10]);
        assert_eq!(kill_order(&tree_from(42, &[])), [42]);
        // A lister reporting a cycle does not loop.
        let cycle = [(2, 1), (1, 2)];
        assert_eq!(kill_order(&tree_from(1, &cycle)), [2, 1]);
    }

    /// The platform lister and the `ps` snapshot find the same live tree,
    /// and `kill_all` takes all of it.
    #[cfg(unix)]
    #[test]
    fn a_live_tree_is_listed_and_killed_whole() {
        use std::io::BufRead;
        let mut shell = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "sleep 300 & echo $!; (sleep 300 & echo $!; wait) & wait",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let mut lines = std::io::BufReader::new(shell.stdout.take().unwrap()).lines();
        let child: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        let grandchild: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        let root = shell.id();

        let tree = build_process_tree(root);
        let mut found = kill_order(&tree);
        found.sort_unstable();
        assert!(found.contains(&root) && found.contains(&child) && found.contains(&grandchild));
        let snapshot = process_parents();
        let mut from_ps = kill_order(&build_process_tree_with(root, |parent| {
            children_in(&snapshot, parent)
        }));
        from_ps.sort_unstable();
        assert_eq!(found, from_ps);

        kill_all(&tree, libc::SIGKILL);
        let _ = shell.wait();
        for pid in [child, grandchild] {
            // SAFETY: signal 0 only checks that the process exists.
            while !(unsafe { libc::kill(pid as libc::pid_t, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}
