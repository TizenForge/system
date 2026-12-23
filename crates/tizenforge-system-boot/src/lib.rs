//! The choices of the user for the start of the TV, and the services that start with it. The owner service writes the
//! files, and Startup reads them. Both apps have the same package, so no other app can change the files.
pub mod clock;

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;
use tizenforge_app::{AppControl, Application, LaunchId};
use tizenforge_packages::{ApplicationComponentType, ApplicationInfo};
use tizenforge_system_protocol::valid_id;

/// The Home app that Startup opens.
pub const HOME_FILE: &str = "startup-home";
/// One app ID in each line.
pub const OFF_FILE: &str = "services-off";
/// The loader writes this metadata for a service with `onBoot`. The installer of the TV can lose the on-boot flag.
pub const ON_BOOT: &str = "http://tizenforge.github.io/metadata/on-boot";

/// A service has this metadata when it protects the user. The TV shows the text before the user turns the service off.
pub const OFF_WARNING: &str = "http://tizenforge.github.io/metadata/off-warning";
/// A longer text does not fit in the question.
const WARNING_LENGTH: usize = 120;

/// The app ID of Startup in the package of System.
pub fn startup_id(package: &str) -> String {
    format!("{package}.startup")
}

/// The default Home app of the site.
pub fn default_home(package: &str) -> String {
    option_env!("TF_SYSTEM_HOME").map_or_else(|| format!("{}.launcher", package.strip_suffix(".system").unwrap_or(package)), Into::into)
}

/// The Home app that the user chose. `None` when the file is missing or damaged.
pub fn home(dir: &Path) -> Option<String> {
    let id = std::fs::read_to_string(dir.join(HOME_FILE)).ok()?;
    Some(id.trim().to_string()).filter(|id| valid_id(id))
}

/// The services that the user turned off. All services start when the file is missing or damaged.
pub fn services_off(dir: &Path) -> BTreeSet<String> {
    let file = dir.join(OFF_FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                log::warn!("system: cannot read {}: {e}", file.display());
            }
            return BTreeSet::new();
        }
    };
    let ids: Option<BTreeSet<String>> = text.lines().map(|line| valid_id(line).then(|| line.to_string())).collect();
    ids.unwrap_or_else(|| {
        log::warn!("system: {} is damaged, so all services start", file.display());
        BTreeSet::new()
    })
}

/// True for a service app that starts at boot.
pub fn starts_at_boot(app: &ApplicationInfo) -> bool {
    let on_boot = app.is_on_boot || app.metadata.get(ON_BOOT).is_some_and(|value| value == "true");
    app.component_type == Some(ApplicationComponentType::Service) && on_boot
}

/// The text of the package about the time without its service.
pub fn off_warning(app: &ApplicationInfo) -> Option<String> {
    let text: String = app.metadata.get(OFF_WARNING)?.chars().filter(|c| !c.is_control()).take(WARNING_LENGTH).collect();
    Some(text.trim().to_string()).filter(|text| !text.is_empty())
}

/// Requests the start of a service and does not wait.
pub fn start_service(app: &Application, id: &str) -> tizenforge_app::Result<LaunchId> {
    let mut control = AppControl::new(id);
    control.extra_data.add("__NO_LOADING_LAUNCH", "enable");
    // AMD skips the certificate check of a service of another package for a data-control launch.
    control.extra_data.add("__OSP_LAUNCH_TYPE__", "datacontrol");
    control.send_launch_request_async(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_damaged_file_has_no_choice() {
        let dir = std::env::temp_dir().join(format!("tf-boot-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!((home(&dir), services_off(&dir)), (None, BTreeSet::new()));
        std::fs::write(dir.join(HOME_FILE), "org.example.home\n").unwrap();
        std::fs::write(dir.join(OFF_FILE), "org.test.a\norg.test.b\n").unwrap();
        assert_eq!(home(&dir).as_deref(), Some("org.example.home"));
        assert_eq!(services_off(&dir), ["org.test.a".to_string(), "org.test.b".to_string()].into());
        std::fs::write(dir.join(HOME_FILE), "../x").unwrap();
        assert_eq!(home(&dir), None);
        for damaged in [&b"org.test.a\n\0\0"[..], b"\xff\xfe", b"../a\n", b"\n"] {
            std::fs::write(dir.join(OFF_FILE), damaged).unwrap();
            assert!(services_off(&dir).is_empty(), "{damaged:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_service_starts_with_the_flag_or_the_metadata() {
        let service = |on_boot, metadata: Option<&str>| ApplicationInfo {
            application_id: "org.example.svc".into(),
            package_id: "org.example".into(),
            label: String::new(),
            icon_path: PathBuf::new(),
            executable_path: PathBuf::new(),
            application_type: "dotnet".into(),
            component_type: Some(ApplicationComponentType::Service),
            is_no_display: true,
            is_on_boot: on_boot,
            is_preload: false,
            metadata: metadata.map(|value| (ON_BOOT.to_string(), value.to_string())).into_iter().collect(),
        };
        assert!(starts_at_boot(&service(true, None)));
        assert!(starts_at_boot(&service(false, Some("true"))));
        assert!(!starts_at_boot(&service(false, Some("false"))));
        assert!(!starts_at_boot(&service(false, None)));
        let ui = ApplicationInfo { component_type: Some(ApplicationComponentType::Ui), ..service(true, Some("true")) };
        assert!(!starts_at_boot(&ui));
        let warns = |text: &str| off_warning(&ApplicationInfo { metadata: [(OFF_WARNING.into(), text.into())].into(), ..ui.clone() });
        assert_eq!(off_warning(&ui), None);
        assert_eq!(warns(" \n"), None);
        assert_eq!(warns("All apps\n can connect ").as_deref(), Some("All apps can connect"));
        assert_eq!(warns(&"é".repeat(500)).map(|text| text.chars().count()), Some(WARNING_LENGTH));
    }
}
