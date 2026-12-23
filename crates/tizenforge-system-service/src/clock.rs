//! The time without root. The root worker sets both clocks, but it does not run on a TV that lost its root access. Then
//! this service asks the time servers and saves the error of the hardware clock for Startup.
use std::path::Path;
use std::thread::JoinHandle;
use std::time::Duration;
use tizenforge_system_boot::clock::{CLOCK_FILE, Correction, hardware, now};
use tizenforge_system_core::clock::{Sample, ask, last, save_last, servers};
use tizenforge_system_core::files::write_atomic;
use tizenforge_system_protocol::TimeSync;

/// The worker saves a result in this time, also when no server answers.
const ANSWER: Duration = Duration::from_secs(120);
const RETRY: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct Clock {
    /// The time of the check since the boot, and the result from before the start of the worker.
    check: Option<(Duration, Option<TimeSync>)>,
    /// Gives false when another attempt is necessary.
    task: Option<JoinHandle<bool>>,
}

impl Clock {
    /// The owner service starts the worker now.
    pub fn worker_starts(&mut self, dir: &Path, since_boot: Duration) {
        self.check = Some((since_boot + ANSWER, last(dir)));
    }

    /// True when the worker gave no new result in time.
    fn worker_is_silent(&mut self, dir: &Path, since_boot: Duration) -> bool {
        self.check.take_if(|(at, _)| *at <= since_boot).is_some_and(|(_, before)| last(dir) == before)
    }

    /// The owner service calls this often.
    pub fn check(&mut self, dir: &Path, since_boot: Duration) {
        if let Some(task) = self.task.take_if(|task| task.is_finished())
            && !task.join().unwrap_or(false)
        {
            self.check.get_or_insert_with(|| (since_boot + RETRY, last(dir)));
        }
        if self.task.is_some() || !self.worker_is_silent(dir, since_boot) {
            return;
        }
        log::info!("system: the clock worker gave no result, so this service compares the clocks");
        let dir = dir.to_path_buf();
        let task = std::thread::Builder::new().name("clock".into()).spawn(move || compare(&dir));
        self.task = task.inspect_err(|e| log::warn!("system: cannot compare the clocks: {e}")).ok();
    }
}

/// Stops after the first server with a good answer. False asks for another attempt.
fn compare(dir: &Path) -> bool {
    let servers = servers(dir);
    if servers.is_empty() {
        return true;
    }
    for server in servers {
        let offset = match ask(&server) {
            Ok(Sample { offset, .. }) => offset,
            Err(e) => {
                log::warn!("system: {server}: {e}");
                continue;
            }
        };
        let Some(hardware) = hardware() else {
            log::warn!("system: cannot read the hardware clock");
            return false;
        };
        let correction = Correction::new(hardware, now() + offset);
        log::info!("system: {server} differs by {offset:+.3} s, and the hardware clock is off by {:+.1} s", correction.error);
        if correction.replaces(Correction::load(dir))
            && let Err(e) = write_atomic(&dir.join(CLOCK_FILE), &correction.to_text())
        {
            log::warn!("system: cannot save the error of the hardware clock: {e}");
            return false;
        }
        // The settings show only the server, so the same server again needs no write.
        if !last(dir).is_some_and(|last| last.server == server && last.result.is_ok()) {
            let result = Ok((offset * 1000.0).round() as i64);
            save_last(dir, &TimeSync { at: correction.at as u64, server, result }, &mut None);
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_silent_worker_needs_help() {
        let dir = std::env::temp_dir().join(format!("tf-clock-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let at = Duration::from_secs;
        let result = |at| TimeSync { at, server: "192.0.2.1".into(), result: Err("timed out".into()) };
        let mut clock = Clock::default();
        assert!(!clock.worker_is_silent(&dir, at(1000)), "no worker started");
        for before in [None, Some(result(10))] {
            if let Some(before) = before {
                save_last(&dir, &before, &mut None);
            }
            clock.worker_starts(&dir, at(100));
            assert!(!clock.worker_is_silent(&dir, at(219)), "too early");
            assert!(clock.worker_is_silent(&dir, at(220)));
            assert!(!clock.worker_is_silent(&dir, at(500)), "one check for each start");
        }
        clock.worker_starts(&dir, at(100));
        save_last(&dir, &result(130), &mut None);
        assert!(!clock.worker_is_silent(&dir, at(220)), "a worker without a network");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
