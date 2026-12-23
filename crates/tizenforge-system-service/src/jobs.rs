//! The work that the owner service gives to a worker without a request of an app. Each worker reads the state itself, so
//! a start without need does no harm.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tizenforge_app::{AppControl, Application, Bundle, LaunchId};
use tizenforge_packages::ApplicationManager;
use tizenforge_system_core::{clock, root_id, usb};

const SCAN: Duration = Duration::from_secs(2);

/// True when the package with the root helpers is on the TV. It is optional.
pub fn has_root(app: &Application) -> bool {
    // The TV also has the package while it does not answer, and then a start gives an error.
    ApplicationManager::installed_application(&root_id(app.package_id(), "install")).map_or(true, |app| app.is_some())
}

/// Starts a root helper, or gives a request to it when it runs. Requires appmanager.launch.
pub fn start(app: &Application, entry: &str, data: Bundle) -> tizenforge_app::Result<LaunchId> {
    let mut control = AppControl::new(root_id(app.package_id(), entry));
    control.extra_data = data;
    control.send_launch_request_async(app)
}

pub struct Jobs {
    /// The data folder of the owner service.
    dir: PathBuf,
    scan_at: Instant,
    /// The time since the boot, which also counts while the TV sleeps.
    clock_at: Duration,
    /// Leftovers can come from the time when the owner service did not run.
    check_leftovers: bool,
    usb: usb::Watch,
}

impl Jobs {
    pub fn new(dir: &Path, check_leftovers: bool) -> Jobs {
        Jobs { dir: dir.into(), scan_at: Instant::now(), clock_at: Duration::ZERO, check_leftovers, usb: usb::Watch::default() }
    }

    pub fn due(&self) -> Instant {
        self.scan_at
    }

    /// The entries to start now.
    pub fn take(&mut self, sys: &Path, now: Instant, since_boot: Duration) -> Vec<&'static str> {
        if now < self.scan_at {
            return Vec::new();
        }
        self.scan_at = now + SCAN;
        let mut entries = Vec::new();
        if self.usb.needs_worker(sys) {
            entries.push("usb");
        }
        if since_boot >= self.clock_at {
            self.clock_at = since_boot + clock::INTERVAL;
            if !clock::servers(&self.dir).is_empty() {
                entries.push("time");
            }
        }
        if std::mem::take(&mut self.check_leftovers) {
            entries.push("reap");
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_worker_starts_only_with_servers_and_every_interval() {
        let dir = std::env::temp_dir().join(format!("tf-jobs-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let hour = Duration::from_secs(3600);
        let mut now = Instant::now() + SCAN;
        let mut take = |jobs: &mut Jobs, since_boot| {
            now += SCAN;
            jobs.take(&dir.join("sys"), now, since_boot)
        };
        assert_eq!(take(&mut Jobs::new(&dir, false), hour), ["time"], "the default server");
        clock::save_servers(&dir, &[]).unwrap();
        assert!(take(&mut Jobs::new(&dir, false), hour).is_empty());
        clock::save_servers(&dir, &["192.0.2.1".into()]).unwrap();
        let mut jobs = Jobs::new(&dir, true);
        assert_eq!(take(&mut jobs, hour), ["time", "reap"]);
        assert!(take(&mut jobs, hour * 6).is_empty());
        assert_eq!(take(&mut jobs, hour * 7), ["time"]);
        assert!(jobs.take(&dir.join("sys"), jobs.due() - SCAN / 2, hour * 14).is_empty(), "between two scans");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
