//! The optional package with the workers that need more rights than the owner service of System. The owner service starts
//! each one when there is work, and the workers use the data folder of System.
mod drm;
mod home;
mod install;
mod keys;
mod reap;
mod services;
mod tile;
mod time;
mod usb;

use tizenforge_app::Application;

tizenforge_app::app_main!(main);

/// All services of the package share this library, and the application ID selects the entry.
fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let entry = app.application_id().strip_prefix(app.package_id()).and_then(|entry| entry.strip_prefix('.'));
    match entry.ok_or("unexpected service ID")? {
        "home" => home::run(app),
        "install" => install::run(app),
        "drm" => drm::run(app),
        "time" => time::run(app),
        "reap" => reap::run(app),
        "keys" => keys::run(app),
        "usb" => usb::run(app),
        "services" => services::run(app),
        _ => Err("unexpected service ID".into()),
    }
}

/// The package of the owner service. Its app ID is the same, and only its requests count.
fn system(app: &Application) -> &str {
    app.package_id().strip_suffix(".root").unwrap_or_default()
}
