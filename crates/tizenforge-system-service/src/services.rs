//! Starts the services of the TizenForge packages again after they end. AMD on the S90C does not do this, although the
//! manifest has `auto-restart`.
use crate::off::Off;
use crate::watch::Version;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Bundle, Event};
use tizenforge_packages::{ApplicationComponentType, ApplicationInfo, ApplicationManager};
use tizenforge_system_boot::{ON_BOOT, off_warning, starts_at_boot};
use tizenforge_system_install::{PackageManager, Pkgcmd};
use tizenforge_system_protocol::{Service, valid_id};

/// The first wait before a start. Each start that ends before [`STABLE`] doubles it.
const FIRST: Duration = Duration::from_secs(2);
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// A service that runs this long gets the short wait again.
const STABLE: Duration = Duration::from_secs(10 * 60);
/// The loader writes the context of a service in this metadata.
const CONTEXT: &str = "tizenforge.loader.context";

#[derive(Default)]
struct Entry {
    /// The starts in a row that ended before `STABLE`.
    quick: u32,
    started: Option<Instant>,
    due: Option<Instant>,
    version: Version,
}

#[derive(Default)]
pub struct Keeper {
    entries: HashMap<String, Entry>,
}

impl Keeper {
    pub fn ended(&mut self, id: &str, version: Version, now: Instant) {
        let entry = self.entries.entry(id.to_string()).or_default();
        let updated = std::mem::replace(&mut entry.version, version) != version;
        if updated || entry.started.is_some_and(|at| now.saturating_duration_since(at) >= STABLE) {
            entry.quick = 0;
        }
        let delay = FIRST.saturating_mul(1 << entry.quick.min(16)).min(LONGEST);
        entry.due.get_or_insert(now + delay);
    }

    /// A check of all services, for example at the start of the owner service. It does not change the waits.
    pub fn check(&mut self, id: &str, at: Instant) {
        self.entries.entry(id.to_string()).or_default().due.get_or_insert(at);
    }

    pub fn due(&self) -> Option<Instant> {
        self.entries.values().filter_map(|entry| entry.due).min()
    }

    /// The services to start now.
    pub fn take(&mut self, now: Instant) -> Vec<String> {
        let mut ids = Vec::new();
        for (id, entry) in &mut self.entries {
            if entry.due.take_if(|at| *at <= now).is_some() {
                entry.quick += 1;
                entry.started = Some(now);
                ids.push(id.clone());
            }
        }
        ids
    }
}

/// True for a service that the owner service keeps running. `auto_restart` is the flag in the package database, and
/// `None` when the service cannot read it.
pub fn kept(app: &ApplicationInfo, prefix: &str, own: &str, auto_restart: Option<bool>) -> bool {
    let tizenforge = app.package_id.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('.'));
    let metadata = app.metadata.get(ON_BOOT).is_some_and(|value| value == "true");
    // The installer of the TV loses both flags. Then only the metadata tells that the service starts at boot.
    let wanted = match auto_restart {
        Some(true) => app.is_on_boot || metadata,
        Some(false) => !app.is_on_boot && metadata,
        None => app.is_on_boot || metadata,
    };
    tizenforge && wanted && app.component_type == Some(ApplicationComponentType::Service) && !app.is_preload && app.application_id != own
}

/// The services of the installed TizenForge packages that the owner service keeps running.
pub fn all(prefix: &str, own: &str) -> Vec<String> {
    let apps = ApplicationManager::installed_applications().unwrap_or_else(|e| {
        log::warn!("system: cannot read the apps: {e}");
        Vec::new()
    });
    apps.into_iter()
        .filter(|app| kept(app, prefix, own, ApplicationManager::is_auto_restart(&app.application_id).ok()))
        .map(|app| app.application_id)
        .collect()
}

pub fn is_kept(id: &str, prefix: &str, own: &str) -> bool {
    matches!(ApplicationManager::installed_application(id), Ok(Some(app)) if kept(&app, prefix, own, ApplicationManager::is_auto_restart(id).ok()))
}

/// True for a service that the user can turn on and off.
fn listed(app: &ApplicationInfo, prefix: &str) -> bool {
    // A Samsung app that the TV installed or updated from the store is not a preloaded app.
    let samsung = app.package_id.starts_with("com.samsung.");
    starts_at_boot(app) && !app.is_preload && !samsung && app.package_id != format!("{prefix}.system")
}

/// A service can also get root in another way, so false does not prove that it has no root.
fn declares_root(app: &ApplicationInfo) -> bool {
    app.metadata.get(CONTEXT).is_some_and(|context| context == "root" || context.starts_with("exact:uid=0;"))
}

/// One entry for all services of System that start at boot. It runs only when all of them run.
fn system(prefix: &str, apps: &[ApplicationInfo], running: impl Fn(&str) -> bool) -> Service {
    let package = format!("{prefix}.system");
    let own = || apps.iter().filter(|app| app.package_id == package);
    Service {
        label: "System Services".into(),
        icon: String::new(),
        on: true,
        running: own().filter(|app| starts_at_boot(app)).all(|app| running(&app.application_id)),
        root: own().any(declares_root),
        required: true,
        asks: false,
        application_id: package,
    }
}

/// The services that start at boot, in two lists: the enabled ones and the disabled ones. `None` after an error, because
/// a part of the lists can cause a wrong change.
pub fn at_boot(prefix: &str) -> Option<(Vec<ApplicationInfo>, Vec<ApplicationInfo>)> {
    let (enabled, disabled) = apps()?;
    let pick = |apps: Vec<ApplicationInfo>| apps.into_iter().filter(|app| listed(app, prefix)).collect();
    Some((pick(enabled), pick(disabled)))
}

/// The enabled apps and the disabled apps of the TV.
fn apps() -> Option<(Vec<ApplicationInfo>, Vec<ApplicationInfo>)> {
    let enabled = ApplicationManager::installed_applications().inspect_err(|e| log::warn!("system: cannot read the apps: {e}")).ok()?;
    let disabled =
        ApplicationManager::disabled_applications().inspect_err(|e| log::warn!("system: cannot read the disabled apps: {e}")).ok()?;
    Some((enabled, disabled))
}

/// The services of TizenForge come first, then its add-ons, and then the other services.
fn rank(id: &str, prefix: &str) -> u8 {
    match id.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('.')) {
        Some(rest) if rest.starts_with("addons.") => 1,
        Some(_) => 0,
        None => 2,
    }
}

/// The services with their state: the entry of System, and then the others by their rank and label. The worker ends the
/// services in `ending` now.
pub fn states(prefix: &str, off: &Off, ending: &[String]) -> Option<Vec<Service>> {
    let (enabled, disabled) = apps()?;
    let runs = |id: &str| ApplicationManager::is_running(id).unwrap_or(false);
    let system = system(prefix, &enabled, runs);
    let ends = enabled.iter().map(|app| ending.contains(&app.application_id)).chain(disabled.iter().map(|_| true)).collect::<Vec<_>>();
    let mut services: Vec<Service> = enabled
        .into_iter()
        .chain(disabled)
        .zip(ends)
        .filter(|(app, _)| listed(app, prefix))
        .map(|(app, ends)| Service {
            on: !off.contains(&app.application_id),
            // The old process of a service that starts again does not count.
            running: runs(&app.application_id) && !(ends && !off.contains(&app.application_id)),
            root: declares_root(&app),
            required: false,
            asks: off_warning(&app).is_some(),
            label: if app.label.trim().is_empty() { app.application_id.clone() } else { app.label },
            icon: app.icon_path.to_string_lossy().into(),
            application_id: app.application_id,
        })
        .collect();
    services.sort_by_cached_key(|service| {
        (rank(&service.application_id, prefix), service.label.to_lowercase(), service.application_id.clone())
    });
    services.insert(0, system);
    Some(services)
}

/// The root worker changes these services.
pub fn change(disable: &[String], enable: &[String]) -> Bundle {
    let mut data = Bundle::default();
    // The TV refuses a launch request with an empty text.
    for (key, ids) in [("disable", disable), ("enable", enable)].into_iter().filter(|(_, ids)| !ids.is_empty()) {
        data.add(key, ids.join("\n"));
    }
    data
}

fn changes(package: &str, caller: Option<&str>, data: &Bundle) -> Vec<(String, bool)> {
    if caller != Some(package) {
        return Vec::new();
    }
    let read = |key| data.get(key).unwrap_or_default().split('\n').filter(|id| valid_id(id)).map(String::from);
    read("disable").map(|id| (id, false)).chain(read("enable").map(|id| (id, true))).collect()
}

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
            for (id, on) in changes(app.package_id(), control.caller_application_id(), &control.extra_data) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn service(id: &str, on_boot: bool, metadata: bool) -> ApplicationInfo {
        ApplicationInfo {
            application_id: id.into(),
            package_id: id.rsplit_once('.').map_or(id, |(package, _)| package).into(),
            label: String::new(),
            icon_path: PathBuf::new(),
            executable_path: PathBuf::new(),
            application_type: "dotnet".into(),
            component_type: Some(ApplicationComponentType::Service),
            is_no_display: true,
            is_on_boot: on_boot,
            is_preload: false,
            metadata: metadata.then(|| (ON_BOOT.to_string(), "true".to_string())).into_iter().collect(),
        }
    }

    #[test]
    fn keeps_the_services_with_auto_restart_or_lost_flags() {
        let (prefix, own) = ("io.tf", "io.tf.system");
        assert!(kept(&service("io.tf.sshd.main", true, false), prefix, own, Some(true)));
        assert!(!kept(&service("io.tf.system.time", true, true), prefix, own, Some(false)), "on-boot without auto-restart");
        assert!(kept(&service("io.tf.sshd.main", false, true), prefix, own, Some(false)), "the installer lost the flags");
        assert!(!kept(&service("io.tf.system.install", false, false), prefix, own, Some(false)));
        assert!(!kept(&service("io.tf.system", true, true), prefix, own, Some(true)), "the owner service itself");
        assert!(!kept(&service("io.tfx.a.b", true, true), prefix, own, Some(true)), "another prefix");
        assert!(!kept(&service("org.other.svc", true, true), prefix, own, Some(true)));
        let ui = ApplicationInfo { component_type: Some(ApplicationComponentType::Ui), ..service("io.tf.launcher.ui", true, true) };
        assert!(!kept(&ui, prefix, own, Some(true)));
    }

    #[test]
    fn lists_the_services_of_the_installed_apps() {
        let listed = |app: &ApplicationInfo| listed(app, "io.tf");
        assert!(listed(&service("io.tf.sshd", true, false)));
        assert!(listed(&service("org.other.svc", false, true)));
        assert!(!listed(&service("org.other.svc", false, false)));
        assert!(!listed(&service("io.tf.system.keys", true, true)));
        assert!(!listed(&service("com.samsung.tv.lightweight-node-service", true, false)));
        assert!(!listed(&ApplicationInfo { is_preload: true, ..service("org.other.svc", true, true) }));
        let ui = ApplicationInfo { component_type: Some(ApplicationComponentType::Ui), ..service("io.tf.launcher.ui", true, true) };
        assert!(!listed(&ui));
    }

    #[test]
    fn the_add_ons_come_between_tizenforge_and_the_other_services() {
        let ranks = ["io.tf.sshd", "io.tf.addons.hdmi", "org.other.svc", "io.tfx.a"].map(|id| rank(id, "io.tf"));
        assert_eq!(ranks, [0, 1, 2, 2]);
    }

    #[test]
    fn system_is_one_required_entry_that_needs_all_its_services() {
        let keys = service("io.tf.system.keys", true, true);
        let owner = ApplicationInfo { package_id: "io.tf.system".into(), ..service("io.tf.system", true, true) };
        let mut worker = service("io.tf.system.time", false, false);
        worker.metadata.insert(CONTEXT.into(), "root".into());
        let apps = [owner, keys, worker, service("io.tf.sshd.main", true, true)];
        let state = |stopped: &str| system("io.tf", &apps, |id| id != stopped);
        assert!(state("io.tf.system.time").running, "a worker runs only when there is work");
        assert!(state("io.tf.sshd.main").running);
        assert!(!state("io.tf.system.keys").running);
        let state = state("");
        assert!(state.root && state.required && state.on);
        assert_eq!(state.application_id, "io.tf.system");
    }

    #[test]
    fn root_comes_from_the_context_of_the_loader() {
        let with = |context: &str| {
            let mut app = service("org.other.svc", true, true);
            app.metadata.insert(CONTEXT.into(), context.into());
            declares_root(&app)
        };
        assert!(with("root") && with("exact:uid=0;gid=0;groups=;caps=;smack=User"));
        assert!(!with("sdk") && !with("exact:uid=5001;gid=100;groups=;caps=;smack=_"));
        assert!(!declares_root(&service("org.other.svc", true, true)));
    }

    #[test]
    fn the_worker_obeys_only_its_own_package() {
        let data = change(&["io.tf.a".into()], &["io.tf.b".into(), "io.tf.c".into()]);
        let expected = [("io.tf.a", false), ("io.tf.b", true), ("io.tf.c", true)].map(|(id, on)| (id.to_string(), on));
        assert_eq!(changes("io.tf.system", Some("io.tf.system"), &data), expected);
        assert!(changes("io.tf.system", Some("org.other"), &data).is_empty());
        assert!(changes("io.tf.system", None, &data).is_empty());
        assert!(changes("io.tf.system", Some("io.tf.system"), &change(&[], &[])).is_empty());
    }

    #[test]
    fn the_wait_doubles_until_a_service_runs_long() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut keeper = Keeper::default();
        let mut waits = Vec::new();
        let mut now = at(0);
        for _ in 0..12 {
            keeper.ended("svc", None, now);
            let due = keeper.due().unwrap();
            waits.push(due.duration_since(now).as_secs());
            assert!(keeper.take(due - Duration::from_millis(1)).is_empty());
            assert_eq!(keeper.take(due), ["svc"]);
            now = due + Duration::from_secs(1);
        }
        assert_eq!(waits, [2, 4, 8, 16, 32, 64, 128, 256, 512, 600, 600, 600]);
        keeper.ended("svc", None, now + STABLE);
        assert_eq!(keeper.due(), Some(now + STABLE + FIRST), "a long run resets the wait");
        assert_eq!(keeper.take(now + STABLE + FIRST), ["svc"]);
        assert_eq!(keeper.due(), None);
        let (now, update) = (now + STABLE + FIRST, Some(std::time::SystemTime::UNIX_EPOCH));
        keeper.ended("svc", update, now);
        assert_eq!(keeper.due(), Some(now + FIRST), "an update resets the wait");
    }
}
