mod ask;
mod clock;
mod close;
mod ended;
mod home;
mod install_user;
mod installer;
mod jobs;
mod off;
mod options;
mod owner;
mod services;
mod watch;
mod worker;

use tizenforge_app::Application;

tizenforge_app::app_main!(main);

/// All services of the package share this library, and the application ID selects the entry.
fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    match app.application_id().strip_prefix(app.package_id()) {
        Some("") => owner::run(app),
        Some(".home") => worker::run(app),
        Some(".install-user") => install_user::run(app),
        Some(entry) if entry.starts_with('.') => tizenforge_system_root::run(app, &entry[1..]),
        _ => Err("unexpected service ID".into()),
    }
}
