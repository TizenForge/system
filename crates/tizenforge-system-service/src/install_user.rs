//! The installer without root. The owner service starts this worker when the root installer got no root access. It builds
//! the package like the root worker, but installs it over SDB instead of with `pkgcmd`.
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_core::data;
use tizenforge_system_core::install::job;
use tizenforge_system_install::{Places, Record, SdbPackages, run as run_job};

/// The file that keeps the Host PC IP across a crash.
const SAVED_IP: &str = "host-ip";

/// Runs one job and ends.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let dir = data(app.package_id());
    let places = Places::owner(app.package_id());
    places.clean_work();
    let saved_ip = dir.join(SAVED_IP);
    SdbPackages::recover(&saved_ip);
    let tv = SdbPackages::new(saved_ip);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.stopped() && Instant::now() < deadline {
        for event in app.wait(deadline.saturating_duration_since(Instant::now()))? {
            let Event::AppControl(control) = event else {
                continue;
            };
            if let Some((number, job)) = job(app.package_id(), control.caller_application_id(), &control.extra_data) {
                let mut record = Record::resume(&dir, number);
                run_job(&job, &places, &tv, &mut record);
                return Ok(());
            }
        }
    }
    Ok(())
}
