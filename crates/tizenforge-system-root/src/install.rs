//! The installer in the root context.
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_core::data;
use tizenforge_system_core::install::{job, tile_app};
use tizenforge_system_install::{Pkgcmd, Places, Record, run as run_job};

/// Requires the root context to install packages.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("the installer requires the root context".into());
    }
    let places = Places::tv(crate::system(app));
    places.clean_work();
    let dir = data(crate::system(app));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.stopped() && Instant::now() < deadline {
        for event in app.wait(deadline.saturating_duration_since(Instant::now()))? {
            let Event::AppControl(control) = event else {
                continue;
            };
            let caller = control.caller_application_id();
            if let Some(home) = tile_app(crate::system(app), caller, &control.extra_data) {
                crate::tile::add(home);
                return Ok(());
            }
            if let Some((number, job)) = job(crate::system(app), caller, &control.extra_data) {
                let mut record = Record::resume(&dir, number);
                run_job(&job, &places, &Pkgcmd, &mut record);
                return Ok(());
            }
        }
    }
    Ok(())
}
