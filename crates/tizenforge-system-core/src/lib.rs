//! What the owner service and its workers share: the IDs, the requests and the files. The owner service checks each
//! request of an app, and a worker accepts a request only from the owner service.
pub mod clock;
pub mod files;
pub mod install;
pub mod keys;
pub mod services;
pub mod startup;
pub mod usb;
#[cfg(any(test, feature = "fake"))]
pub mod usb_fake;

use std::path::PathBuf;
use std::time::Duration;
use tizenforge_system_install::Places;

/// The app ID of a worker in the package of the owner service.
pub fn id(package: &str, entry: &str) -> String {
    format!("{package}.{entry}")
}

/// The package with the root helpers of this System package. It is optional.
pub fn root_package(system: &str) -> String {
    format!("{system}.root")
}

/// The app ID of a root helper.
pub fn root_id(system: &str, entry: &str) -> String {
    id(&root_package(system), entry)
}

/// True for a request of the owner service. Its app ID is the ID of its package.
pub fn from_owner(package: &str, caller: Option<&str>) -> bool {
    caller == Some(package)
}

/// The data folder of the owner service. A root app has another one.
pub fn data(package: &str) -> PathBuf {
    Places::tv(package).data.join(package).join("data")
}

pub fn uptime() -> Duration {
    let text = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    let seconds = text.split(' ').next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(f64::MAX);
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}
