//! The workers that need more rights than the owner service. The owner service starts each one when there is work.
mod drm;
mod install;
mod keys;
mod reap;
mod services;
mod tile;
mod time;
mod usb;

use tizenforge_app::Application;

/// Runs the worker with this entry name.
pub fn run(app: &Application, entry: &str) -> Result<(), Box<dyn std::error::Error>> {
    match entry {
        "install" => install::run(app),
        "drm" => drm::run(app),
        "time" => time::run(app),
        "reap" => reap::run(app),
        "keys" => keys::run(app),
        "usb" => usb::run(app),
        "services" => services::run(app),
        _ => Err("unexpected worker ID".into()),
    }
}
