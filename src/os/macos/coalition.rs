//! Ensures nothing from Midterm stays running on exit. macOS places everything launched from the
//! app into its coalition, including processes that outlive their shell (`nohup`, `setsid`, agent
//! daemons such as `codex app-server` or `opencode serve`). As long as any process remains in the
//! coalition, LaunchServices considers the app alive (`exited-with-subordinates` in `lsappinfo`)
//! and the Dock shows "Running in background" even after `midterm` exits; leftovers from a
//! previous run cause the same issue on the next exit (`relatedCoalitionPIDs`).
//!
//! Removing children from the coalition at spawn requires privileges, and
//! `responsibility_spawnattrs_setdisclaim` does not change it (tested on macOS 27), so we clean
//! up any remaining processes on exit.

use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};

/// Process start time (microseconds since 1970) if still alive (zombies have already exited).
fn born(pid: i32) -> Option<u64> {
    ffi::proc::info(pid).filter(|i| !i.zombie).map(|i| i.start_us)
}

/// XPC service (WebKit, autofill, AppKit…): also in the coalition, but launched by `launchd` for
/// the app and torn down with it. They ignore SIGTERM, so counting them would wait out the full
/// grace period on every exit.
fn xpc_service(pid: i32) -> bool {
    ffi::proc::path(pid).is_some_and(|p| p.contains(".xpc/"))
}

/// Other live processes in our coalition, or `None` if the coalition is not ours: when launched
/// from a terminal (benchmarks, `cargo run`), we share that terminal app's coalition, which
/// started earlier. `spare` is a process that must outlive us (see [`close`]).
fn leftovers(spare: Option<u32>) -> Option<Vec<i32>> {
    let me = std::process::id() as i32;
    let id = ffi::proc::coalition(me)?;
    let since = born(me)?;
    let others = ffi::proc::all_pids()
        .into_iter()
        .map(|pid| pid as i32)
        .filter(|&pid| pid != me && ffi::proc::coalition(pid) == Some(id))
        .filter_map(|pid| Some((pid, born(pid)?)));
    to_close(since, others, spare, xpc_service)
}

/// Filters other coalition members (paired with their start times) down to those that should be
/// terminated. In our own app coalition every member started after us (`since`): if any started
/// earlier, the coalition belongs to another app.
fn to_close(
    since: u64,
    others: impl Iterator<Item = (i32, u64)>,
    spare: Option<u32>,
    service: impl Fn(i32) -> bool,
) -> Option<Vec<i32>> {
    let mut left = Vec::new();
    for (pid, born) in others {
        if born < since {
            return None;
        }
        if spare != Some(pid as u32) && !service(pid) {
            left.push(pid);
        }
    }
    Some(left)
}

fn send(pids: &[i32], sig: Signal) {
    for pid in pids.iter().filter_map(|&p| Pid::from_raw(p)) {
        let _ = kill_process(pid, sig);
    }
}

/// Called on app exit after shells have been hung up: sends SIGTERM to remaining coalition
/// members, then SIGKILL after `grace` to any survivors. Interactive shells ignore SIGTERM; the
/// earlier SIGHUP gives them until then to save history. Returns as soon as none remain.
///
/// `spare` is left untouched: the helper installing a pending update waits for us to exit, and
/// killing it here would abort the update and prevent midterm from relaunching. It is our child
/// and nobody else reaps it, so its PID cannot be reused.
pub fn close(grace: Duration, spare: Option<u32>) {
    let Some(mut left) = leftovers(spare).filter(|l| !l.is_empty()) else { return };
    send(&left, Signal::TERM);
    let until = Instant::now() + grace;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        left.retain(|&pid| born(pid).is_some());
        if left.is_empty() {
            return;
        }
        if Instant::now() >= until {
            // One final full scan in case a grandchild spawned before `SIGKILL`.
            if let Some(final_left) = leftovers(spare).filter(|l| !l.is_empty()) {
                send(&final_left, Signal::KILL);
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests run in the launching terminal's coalition: not ours, so untouched.
    #[test]
    fn leaves_alone_a_coalition_that_is_not_ours() {
        assert_eq!(leftovers(None), None);
        let start = Instant::now();
        close(Duration::from_secs(5), None);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn the_update_helper_outlives_us_and_the_rest_does_not() {
        // (pid, start_time): a daemon, the update helper, and an XPC service.
        let others = [(20, 105), (21, 110), (22, 101)];
        let service = |pid| pid == 22;
        assert_eq!(to_close(100, others.into_iter(), Some(21), service), Some(vec![20]));
        assert_eq!(to_close(100, others.into_iter(), None, service), Some(vec![20, 21]));
        // A process older than us: the coalition belongs to another app, so touch nothing.
        assert_eq!(to_close(104, others.into_iter(), Some(21), service), None);
    }
}
