//! Ends the processes that an Android app leaves after a crash or a kill for memory. AMD ends the process group of an
//! app only when it closes the app itself. The Smack label of the package marks each process of the app, also after
//! `setsid`, and the app cannot change it. The owner service starts this worker, and the worker ends without leftovers.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_core::from_owner;
use tizenforge_system_install::{Places, is_wrapper};
use tizenforge_system_protocol::decode_close;

/// The Smack label of the processes of a package is this prefix and the package ID.
pub const PACKAGE_LABEL: &str = "User::Pkg::";
/// The start of the name of the process that starts the apps.
const LAUNCHPAD: &str = "launchpad";
const SCAN: Duration = Duration::from_secs(10);
/// A leftover in the process group of its app. AMD can still be at work on it.
const SETTLE: Duration = Duration::from_secs(10);
/// A leftover with its own process group. The log writer and the dex2oat script of ATL end on their own when the app
/// ends, so only one that waits much longer is stuck.
const HELPER: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
    /// With the PID, it identifies the process also after the PID is used again.
    pub start: u64,
    pub comm: String,
    pub label: String,
}

type Key = (i32, u64);

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let apps = Places::tv(crate::system(app)).apps;
    let mut seen = HashMap::new();
    let mut settled = Instant::now() + SETTLE;
    log::info!("system-reap: ready");
    while !app.stopped() {
        let late = Instant::now() >= settled;
        let processes = scan();
        for victim in plan(&processes, &wrappers(&processes, &apps), Instant::now(), &mut seen) {
            match kill(victim) {
                Ok(()) => log::warn!("system-reap: ended {} {} of {}", victim.pid, victim.comm, victim.label),
                Err(e) => log::warn!("system-reap: cannot end {} {}: {e}", victim.pid, victim.comm),
            }
        }
        if late && seen.is_empty() {
            break;
        }
        for event in app.wait(SCAN)? {
            match event {
                Event::Terminate => return Ok(()),
                // Each app can start this service, and only the owner service checks a request.
                Event::AppControl(control) if from_owner(crate::system(app), control.caller_application_id()) => {
                    settled = Instant::now() + SETTLE;
                    if let Some((id, pid)) = decode_close(&control.extra_data) {
                        match close(pid) {
                            Ok(()) => log::warn!("system-reap: ended {id} as {pid}"),
                            Err(e) => log::warn!("system-reap: cannot end {id} as {pid}: {e}"),
                        }
                    }
                }
                _ => {}
            }
        }
    }
    log::info!("system-reap: done");
    Ok(())
}

/// Ends an app and its process group, as AMD does.
fn close(pid: u32) -> io::Result<()> {
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    let main = read(pid).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !read(main.ppid).is_some_and(|parent| parent.comm.starts_with(LAUNCHPAD)) {
        return Err(io::Error::other("the process is no app"));
    }
    kill(&main)?;
    if main.pgid == main.pid {
        // The group is empty when the app had no children.
        // SAFETY: kill has no memory preconditions.
        unsafe { libc::kill(-main.pgid, libc::SIGKILL) };
    }
    Ok(())
}

/// The labels of the Android apps that have processes.
fn wrappers<'a>(processes: &'a [Process], apps: &Path) -> HashSet<&'a str> {
    let labels: HashSet<&str> = processes.iter().map(|p| p.label.as_str()).collect();
    labels.into_iter().filter(|label| label.strip_prefix(PACKAGE_LABEL).is_some_and(|id| is_wrapper(apps, id))).collect()
}

/// Gives the leftovers to end now. `seen` keeps the time when each leftover was found first.
pub fn plan<'a>(processes: &'a [Process], wrappers: &HashSet<&str>, now: Instant, seen: &mut HashMap<Key, Instant>) -> Vec<&'a Process> {
    let comms: HashMap<i32, &str> = processes.iter().map(|p| (p.pid, p.comm.as_str())).collect();
    let from_launchpad = |p: &Process| comms.get(&p.ppid).is_some_and(|comm| comm.starts_with(LAUNCHPAD));
    let apps: Vec<&Process> = processes.iter().filter(|p| wrappers.contains(p.label.as_str())).collect();
    let mains: HashSet<i32> = apps.iter().filter(|p| from_launchpad(p)).map(|p| p.pid).collect();
    let running: HashSet<&str> = apps.iter().filter(|p| mains.contains(&p.pid)).map(|p| p.label.as_str()).collect();
    let mut victims = Vec::new();
    let mut current = HashSet::new();
    for p in apps.into_iter().filter(|p| !mains.contains(&p.pid)) {
        let own_session = p.sid == p.pid;
        if mains.contains(&p.sid) || (own_session && running.contains(p.label.as_str())) {
            continue;
        }
        let key = (p.pid, p.start);
        current.insert(key);
        let found = *seen.entry(key).or_insert(now);
        let in_app_group = p.pgid == p.sid && !own_session;
        if now.saturating_duration_since(found) >= if in_app_group { SETTLE } else { HELPER } {
            victims.push(p);
        }
    }
    seen.retain(|key, _| current.contains(key));
    victims
}

fn scan() -> Vec<Process> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).filter_map(read).collect()
}

fn read(pid: i32) -> Option<Process> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let label = fs::read_to_string(format!("/proc/{pid}/attr/current")).ok()?;
    parse_stat(&stat, label.trim_end_matches(['\0', '\n']))
}

/// The name can have spaces and brackets, so the fields start after the last `)`.
pub fn parse_stat(stat: &str, label: &str) -> Option<Process> {
    let (head, tail) = stat.rsplit_once(')')?;
    let (pid, comm) = head.split_once(" (")?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    let number = |at: usize| fields.get(at)?.parse().ok();
    Some(Process {
        pid: pid.trim().parse().ok()?,
        ppid: number(1)?,
        pgid: number(2)?,
        sid: number(3)?,
        start: fields.get(19)?.parse().ok()?,
        comm: comm.into(),
        label: label.into(),
    })
}

/// The pidfd holds the process, so the check and the signal reach the same one.
fn kill(victim: &Process) -> io::Result<()> {
    // SAFETY: the syscall takes a PID and flags, and gives a new file descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, victim.pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and has no other owner.
    let pidfd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    if read(victim.pid).is_none_or(|now| now.start != victim.start || now.label != victim.label) {
        return Err(io::Error::other("the process changed"));
    }
    // SAFETY: a valid pidfd, a signal number, no siginfo and no flags.
    let result =
        unsafe { libc::syscall(libc::SYS_pidfd_send_signal, pidfd.as_raw_fd(), libc::SIGKILL, std::ptr::null::<libc::siginfo_t>(), 0) };
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "User::Pkg::org.smarttube.stable";

    fn process(pid: i32, ppid: i32, pgid: i32, sid: i32, comm: &str, label: &str) -> Process {
        Process { pid, ppid, pgid, sid, start: pid as u64 * 7, comm: comm.into(), label: label.into() }
    }

    /// The processes of SmartTube on the TV: the app, the log writer, the dex2oat script, the web engine and a
    /// `Runtime.exec` child.
    fn smarttube(with_app: bool) -> Vec<Process> {
        let mut list = vec![
            process(1, 0, 1, 1, "systemd", "System"),
            process(371, 1, 371, 371, "launchpad-proce", "System"),
            process(3917, 3900, 3917, 3900, "cat", APP),
            process(3946, 3900, 3946, 3900, "sh", APP),
            process(3950, 3946, 3946, 3900, "ld-linux.so.3", APP),
            process(4017, 3900, 3900, 3900, "efl_webprocess", APP),
            process(4044, 4017, 3900, 3900, "efl_webprocess", APP),
            process(4100, 3900, 3900, 3900, "sleep", APP),
            process(4200, 1, 4200, 4200, "daemon", APP),
            process(5000, 371, 5000, 5000, "DN_rge.launcher", "User::Pkg::io.github.tizenforge.launcher"),
            process(5001, 1, 5001, 5000, "sleep", "User::Pkg::io.github.tizenforge.launcher"),
        ];
        if with_app {
            list.push(process(3900, 371, 3900, 3900, "DN_ttube.stable", APP));
        }
        list
    }

    fn pids(victims: Vec<&Process>) -> Vec<i32> {
        let mut pids: Vec<i32> = victims.iter().map(|p| p.pid).collect();
        pids.sort_unstable();
        pids
    }

    #[test]
    fn a_running_app_keeps_all_its_processes() {
        let (list, mut seen) = (smarttube(true), HashMap::new());
        let now = Instant::now();
        assert!(plan(&list, &HashSet::from([APP]), now, &mut seen).is_empty());
        assert!(plan(&list, &HashSet::from([APP]), now + HELPER * 2, &mut seen).is_empty());
        assert!(seen.is_empty());
    }

    #[test]
    fn the_group_of_an_ended_app_ends_and_its_helpers_get_time() {
        let (list, mut seen) = (smarttube(false), HashMap::new());
        let now = Instant::now();
        assert!(plan(&list, &HashSet::from([APP]), now, &mut seen).is_empty(), "AMD can still be at work");
        assert_eq!(pids(plan(&list, &HashSet::from([APP]), now + SETTLE, &mut seen)), [4017, 4044, 4100]);
        let helpers = [3917, 3946, 3950, 4200];
        let left: Vec<Process> = list.into_iter().filter(|p| !matches!(p.pid, 4017 | 4044 | 4100)).collect();
        assert!(plan(&left, &HashSet::from([APP]), now + HELPER - SETTLE, &mut seen).is_empty());
        assert_eq!(pids(plan(&left, &HashSet::from([APP]), now + HELPER, &mut seen)), helpers);
    }

    #[test]
    fn other_packages_and_a_used_again_pid_are_new() {
        let mut list = smarttube(false);
        let mut seen = HashMap::new();
        let now = Instant::now();
        plan(&list, &HashSet::from([APP]), now, &mut seen);
        list.iter_mut().filter(|p| p.pid == 4100).for_each(|p| p.start += 1);
        let victims = pids(plan(&list, &HashSet::from([APP]), now + SETTLE, &mut seen));
        assert_eq!(victims, [4017, 4044], "the launcher is not an Android app, and 4100 is another process");
    }

    #[test]
    fn a_new_start_of_the_app_does_not_save_the_leftovers() {
        let mut list = smarttube(false);
        list.push(process(6000, 371, 6000, 6000, "DN_ttube.stable", APP));
        let mut seen = HashMap::new();
        let now = Instant::now();
        plan(&list, &HashSet::from([APP]), now, &mut seen);
        assert_eq!(pids(plan(&list, &HashSet::from([APP]), now + SETTLE, &mut seen)), [4017, 4044, 4100]);
        assert!(plan(&list, &HashSet::from([APP]), now + HELPER, &mut seen).iter().all(|p| p.pid != 4200), "a daemon of the running app");
    }

    #[test]
    fn the_stat_line_gives_the_fields() {
        let line = "3917 (cat (x) y) S 3900 3917 3900 0 -1 4194560 95 0 0 0 0 0 0 0 39 19 1 0 1234567 3 4 5\n";
        let parsed = parse_stat(line, APP).unwrap();
        assert_eq!(
            parsed,
            Process { pid: 3917, ppid: 3900, pgid: 3917, sid: 3900, start: 1234567, comm: "cat (x) y".into(), label: APP.into() }
        );
        assert_eq!(parse_stat("12 (x) S 1", APP), None);
    }
}
