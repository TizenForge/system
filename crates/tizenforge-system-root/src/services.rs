//! Disables and enables the services of other packages.
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_core::services::changes;
use tizenforge_system_install::{PackageManager, Pkgcmd};

/// Requires the root context to disable an app of another package.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("the service worker requires the root context".into());
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.stopped() && Instant::now() < deadline {
        for event in app.wait(deadline.saturating_duration_since(Instant::now()))? {
            let Event::AppControl(control) = event else {
                continue;
            };
            for (id, on) in changes(crate::system(app), control.caller_application_id(), &control.extra_data) {
                match Pkgcmd.enable(&id, on) {
                    Ok(()) => log::info!("system: {id} is {}", if on { "on" } else { "off" }),
                    Err(e) => log::warn!("system: cannot turn {id} {}: {e}", if on { "on" } else { "off" }),
                }
            }
            return Ok(());
        }
    }
    Ok(())
}
