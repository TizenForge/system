mod ask;
mod clock;
mod close;
mod ended;
#[cfg(test)]
mod home;
mod home_sdb;
mod install_user;
mod installer;
mod jobs;
mod off;
mod options;
mod owner;
mod services;
mod watch;

use tizenforge_app::Application;

tizenforge_app::app_main!(main);

/// All services of the package share this library, and the application ID selects the entry.
fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    match app.application_id().strip_prefix(app.package_id()) {
        Some("") => owner::run(app),
        Some(".home") => home_sdb::run(app),
        Some(".install-user") => install_user::run(app),
        _ => Err("unexpected service ID".into()),
    }
}
