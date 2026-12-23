//! Starts the services of the TizenForge packages again after they end. AMD on the S90C does not do this, although the
//! manifest has `auto-restart`.
use crate::off::Off;
use crate::watch::Version;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tizenforge_packages::{ApplicationComponentType, ApplicationInfo, ApplicationManager};
use tizenforge_system_boot::{ON_BOOT, off_warning, starts_at_boot};
use tizenforge_system_core::root_package;
use tizenforge_system_protocol::{Service, ServiceReason, ServiceState};

/// The first wait before a start. Each start that ends before [`STABLE`] doubles it.
const FIRST: Duration = Duration::from_secs(2);
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// A service that runs this long gets the short wait again.
const STABLE: Duration = Duration::from_secs(10 * 60);
/// After this number of quick ends in a row, the service failed. The starts continue.
const FAILS: u32 = 3;
/// A service that failed must run this long before it counts as running.
const SETTLED: Duration = Duration::from_secs(60);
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

    /// True for a service that ends again and again soon after its start.
    pub fn fails(&self, id: &str, now: Instant) -> bool {
        let quick = |entry: &Entry| entry.quick >= FAILS && entry.started.is_some_and(|at| now.saturating_duration_since(at) < SETTLED);
        self.entries.get(id).is_some_and(|entry| quick(entry) || (entry.quick >= FAILS && entry.due.is_some()))
    }

    /// The user turned the service on or off, so the old ends do not count.
    pub fn forget(&mut self, id: &str) {
        self.entries.remove(id);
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
    starts_at_boot(app) && !app.is_preload && !samsung && !is_system(&app.package_id, prefix)
}

fn is_system(package: &str, prefix: &str) -> bool {
    let system = format!("{prefix}.system");
    package == system || package == root_package(&system)
}

/// A service can also get root in another way, so false does not prove that it has no root.
pub fn declares_root(app: &ApplicationInfo) -> bool {
    app.metadata.get(CONTEXT).is_some_and(|context| context == "root" || context.starts_with("exact:uid=0;"))
}

/// What the owner service knows about one service.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    pub on: bool,
    pub running: bool,
    /// System keeps it running, or started it some seconds ago.
    pub starts: bool,
    pub fails: bool,
    /// The root worker ends it now.
    pub ends: bool,
    /// The TV starts it at boot.
    pub flag: bool,
    /// It needs root, and a root helper got none.
    pub no_root: bool,
}

pub fn state(facts: Facts) -> (ServiceState, Option<ServiceReason>) {
    match facts {
        Facts { on: true, fails: true, no_root, .. } => {
            (ServiceState::Failed, Some(if no_root { ServiceReason::NoRoot } else { ServiceReason::KeepsStopping }))
        }
        Facts { on: true, running: true, .. } => (ServiceState::Running, None),
        Facts { on: true, starts: true, .. } => (ServiceState::Starting, None),
        Facts { running: false, .. } => (ServiceState::Stopped, None),
        Facts { ends: true, .. } => (ServiceState::Stopping, None),
        Facts { flag: true, .. } => (ServiceState::Running, Some(ServiceReason::StartedByTv)),
        _ => (ServiceState::Running, Some(ServiceReason::UntilRestart)),
    }
}

/// One entry for all services of a package of System that start at boot. It has the first state that is not `Running`.
fn system(
    package: String,
    label: &str,
    apps: &[ApplicationInfo],
    state: impl Fn(&ApplicationInfo) -> (ServiceState, Option<ServiceReason>),
) -> Service {
    let own = || apps.iter().filter(|app| app.package_id == package);
    let states = own().filter(|app| starts_at_boot(app)).map(state);
    let (state, reason) = states.max_by_key(|(state, _)| *state != ServiceState::Running).unwrap_or((ServiceState::Running, None));
    Service {
        label: label.into(),
        icon: String::new(),
        on: true,
        state,
        reason,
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

/// The services with their state: the entry of System, and then the others by their rank and label. `facts` completes
/// what the owner service knows about a service.
pub fn states(prefix: &str, off: &Off, ending: &[String], facts: impl Fn(&ApplicationInfo, Facts) -> Facts) -> Option<Vec<Service>> {
    let (enabled, disabled) = apps()?;
    let runs = |id: &str| ApplicationManager::is_running(id).unwrap_or(false);
    let look = |app: &ApplicationInfo, on: bool, running: bool| {
        let known = Facts { on, running, flag: app.is_on_boot, ..Facts::default() };
        state(facts(app, known))
    };
    let part = |app: &ApplicationInfo| look(app, true, runs(&app.application_id));
    let package = format!("{prefix}.system");
    let root = root_package(&package);
    let has_root = enabled.iter().any(|app| app.package_id == root);
    let root = has_root.then(|| system(root, "System Service", &enabled, part));
    let own = system(package, "System Service", &enabled, part);
    let ends = enabled.iter().map(|app| ending.contains(&app.application_id)).chain(disabled.iter().map(|_| true)).collect::<Vec<_>>();
    let mut services: Vec<Service> = enabled
        .into_iter()
        .chain(disabled)
        .zip(ends)
        .filter(|(app, _)| listed(app, prefix))
        .map(|(app, ends)| {
            let on = !off.contains(&app.application_id);
            // The old process of a service that starts again does not count.
            let (state, reason) = look(&app, on, runs(&app.application_id) && !(ends && on));
            Service {
                on,
                state,
                reason,
                root: declares_root(&app),
                required: false,
                asks: off_warning(&app).is_some(),
                label: if app.label.trim().is_empty() { app.application_id.clone() } else { app.label },
                icon: app.icon_path.to_string_lossy().into(),
                application_id: app.application_id,
            }
        })
        .collect();
    services.sort_by_cached_key(|service| {
        (rank(&service.application_id, prefix), service.label.to_lowercase(), service.application_id.clone())
    });
    services.splice(0..0, std::iter::once(own).chain(root));
    Some(services)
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
        assert!(!kept(&service("io.tf.system.root.time", true, true), prefix, own, Some(false)), "on-boot without auto-restart");
        assert!(kept(&service("io.tf.sshd.main", false, true), prefix, own, Some(false)), "the installer lost the flags");
        assert!(!kept(&service("io.tf.system.root.install", false, false), prefix, own, Some(false)));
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
        assert!(!listed(&service("io.tf.system.root.keys", true, true)));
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
    fn each_system_package_is_one_required_entry() {
        let owner = ApplicationInfo { package_id: "io.tf.system".into(), ..service("io.tf.system", true, true) };
        let mut worker = service("io.tf.system.root.time", false, false);
        worker.metadata.insert(CONTEXT.into(), "root".into());
        let apps = [owner, service("io.tf.system.root.keys", true, true), worker, service("io.tf.sshd.main", true, true)];
        let state = |package: &str, stopped: &str| {
            let state = |app: &ApplicationInfo| match app.application_id != stopped {
                true => (ServiceState::Running, None),
                false => (ServiceState::Failed, Some(ServiceReason::KeepsStopping)),
            };
            system(package.into(), "System", &apps, state)
        };
        let runs = |package: &str, stopped: &str| state(package, stopped).state == ServiceState::Running;
        let (own, root) = ("io.tf.system", "io.tf.system.root");
        assert!(runs(root, "io.tf.system.root.time"), "a worker runs only when there is work");
        assert!(!runs(root, "io.tf.system.root.keys"));
        assert!(runs(own, "io.tf.system.root.keys"), "System works without its root helpers");
        assert!(runs(own, "io.tf.sshd.main") && !runs(own, own));
        assert!(state(root, "").root && !state(own, "").root);
        assert!(state(own, "").required && state(own, "").on);
        assert_eq!(state(own, "").application_id, own);
    }

    #[test]
    fn the_state_tells_what_the_process_does() {
        let on = Facts { on: true, ..Facts::default() };
        assert_eq!(state(Facts { running: true, flag: true, ..on }), (ServiceState::Running, None));
        assert_eq!(state(Facts { starts: true, ..on }), (ServiceState::Starting, None));
        assert_eq!(state(on), (ServiceState::Stopped, None), "a service of another developer ended");
        let fails = Facts { fails: true, starts: true, ..on };
        assert_eq!(state(fails), (ServiceState::Failed, Some(ServiceReason::KeepsStopping)));
        assert_eq!(state(Facts { running: true, ..fails }).0, ServiceState::Failed, "it runs for some seconds only");
        assert_eq!(state(Facts { no_root: true, ..fails }).1, Some(ServiceReason::NoRoot));
        let off = Facts { running: true, ..Facts::default() };
        assert_eq!(state(Facts { ends: true, flag: true, ..off }), (ServiceState::Stopping, None));
        assert_eq!(state(Facts { flag: true, ..off }), (ServiceState::Running, Some(ServiceReason::StartedByTv)));
        assert_eq!(state(off), (ServiceState::Running, Some(ServiceReason::UntilRestart)));
        assert_eq!(state(Facts { running: false, flag: true, ..off }), (ServiceState::Stopped, None));
    }

    #[test]
    fn a_service_fails_after_three_quick_ends_until_it_runs_for_a_minute() {
        let mut now = Instant::now();
        let mut keeper = Keeper::default();
        for fails in [false, false, true] {
            keeper.ended("svc", None, now);
            now = keeper.due().unwrap();
            keeper.take(now);
            now += Duration::from_secs(1);
            assert_eq!(keeper.fails("svc", now), fails);
        }
        assert!(!keeper.fails("svc", now + SETTLED));
        keeper.ended("svc", None, now);
        assert!(keeper.fails("svc", now + SETTLED), "it waits for the next start");
        keeper.forget("svc");
        assert!(!keeper.fails("svc", now));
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
