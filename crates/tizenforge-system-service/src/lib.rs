mod ask;
mod close;
mod drm;
mod ended;
mod files;
mod home;
mod installer;
mod jobs;
mod keys;
mod off;
mod options;
mod owner;
mod reap;
mod services;
mod startup;
mod tile;
mod time;
mod usb;
mod watch;
mod worker;

use tizenforge_app::Application;

tizenforge_app::app_main!(main);

/// All services of the package share this library, and the application ID selects the entry.
fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    match app.application_id().strip_prefix(app.package_id()) {
        Some("") => owner::run(app),
        Some(".home") => worker::run(app),
        Some(".install") => installer::run(app),
        Some(".drm") => drm::run(app),
        Some(".time") => time::run(app),
        Some(".reap") => reap::run(app),
        Some(".keys") => keys::run(app),
        Some(".usb") => usb::run(app),
        Some(".services") => services::run(app),
        _ => Err("unexpected service ID".into()),
    }
}
