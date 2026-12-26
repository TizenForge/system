//! The services that start at boot: the ones that ended, and the ones that the user turned on or off.
use super::request::error;
use super::{ATTEMPTS, IDLE, Owner};
use crate::ask::Question;
use crate::{installer, jobs, services};
use std::time::{Duration, Instant};
use tizenforge_app::messages::RemotePort;
use tizenforge_packages::{ApplicationInfo, ApplicationManager, PackageEventType};
use tizenforge_system_protocol::{Response, Service, encode};

/// At boot, Startup starts the services. The page shows a service that did not start as "Starting" until this check.
const SERVICES_CHECK: Duration = Duration::from_secs(30);
/// The time between two comparisons while the worker changes the services.
const SWITCH_CHECK: Duration = Duration::from_millis(500);
/// A service that starts has a process after this time.
const SERVICE_START: Duration = Duration::from_secs(10);
const SWITCH_START: Duration = Duration::from_secs(5);
/// The first worker after a TV start waits for the root bootstrap.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(40);

/// The work to give the services of the TV the state in `Off`.
#[derive(Default)]
pub(super) struct Switch {
    /// The time of the next comparison. `None` when the TV has the right state.
    pub(super) due: Option<Instant>,
    pub(super) worker: Option<Instant>,
    /// The services that the worker ends now.
    pub(super) ending: Vec<String>,
    pub(super) attempts: u32,
    /// The services that the user turned on. The TV does not start them before its next start.
    pub(super) start: Vec<String>,
}

impl Owner<'_> {
    /// Checks all kept services some time after the start of this service, because a service can end while this service
    /// does not run.
    pub(super) fn check_services(&mut self) {
        let at = Instant::now() + SERVICES_CHECK;
        self.services = self.kept_services();
        for id in &self.services {
            self.keeper.check(id, at);
        }
        self.services_at = at;
    }

    /// Without the root helpers, the TV can still start a service that the user turned off, so this service must not do it.
    fn kept_services(&self) -> Vec<String> {
        services::all(&self.prefix, self.app.package_id()).into_iter().filter(|id| !self.off.contains(id)).collect()
    }

    fn is_kept(&self, id: &str) -> bool {
        !self.off.contains(id) && services::is_kept(id, &self.prefix, self.app.package_id())
    }

    pub(super) fn package_changed(&mut self, change: PackageEventType) {
        if option_env!("TF_SYSTEM_CHECK").is_some() {
            return;
        }
        // A package change can add or replace the code folders of a wrapper.
        std::thread::spawn(tizenforge_system_install::reconcile_code_mounts);
        if change == PackageEventType::Uninstall
            && let Some((enabled, disabled)) = services::at_boot(&self.prefix)
        {
            let known = |id: &str| enabled.iter().chain(&disabled).any(|app| app.application_id == id);
            if let Err(e) = self.off.keep(known) {
                log::warn!("system: cannot save the services: {e}");
            }
        }
        // An update enables a disabled app again.
        self.compare_services();
    }

    pub(super) fn package_changing(&mut self, change: PackageEventType, package_id: &str) {
        if option_env!("TF_SYSTEM_CHECK").is_some() || !unmounts_on_start(change) {
            return;
        }
        // A read-only bind of the old code blocks the package manager during an update or removal.
        let package_id = package_id.to_string();
        std::thread::spawn(move || tizenforge_system_install::unmount_code_mounts(&package_id));
    }

    pub(super) fn compare_services(&mut self) {
        self.switch.due = Some(Instant::now());
        self.switch.attempts = 0;
    }

    /// Compares the services of the TV with the choices of the user, and lets the root worker change the difference.
    pub(super) fn switch_services(&mut self) {
        let now = Instant::now();
        if self.switch.due.is_none_or(|at| at > now) {
            return;
        }
        self.switch.due = Some(now + SWITCH_CHECK);
        let worker = tizenforge_system_core::root_id(self.app.package_id(), "services");
        if let Some(at) = self.switch.worker {
            let running = ApplicationManager::is_running(&worker).unwrap_or(false);
            // AMD can report a worker as not running before it starts.
            if (running || now < at + SWITCH_START) && now < at + SWITCH_TIMEOUT {
                return;
            }
            self.switch.worker = None;
            self.switch.ending.clear();
        }
        let Some((enabled, disabled)) = services::at_boot(&self.prefix) else {
            self.switch.due = None;
            return;
        };
        let ids = |apps: Vec<ApplicationInfo>| apps.into_iter().map(|app| app.application_id).collect::<Vec<_>>();
        let (enabled, disabled) = (ids(enabled), ids(disabled));
        let start: Vec<String> = self.switch.start.extract_if(.., |id| enabled.contains(id)).collect();
        for id in start {
            if ApplicationManager::is_running(&id).unwrap_or(false) {
                continue;
            }
            self.start_service(&id);
        }
        let (disable, enable) = self.off.plan(&enabled, &disabled);
        if disable.is_empty() && enable.is_empty() {
            self.switch = Switch::default();
            self.services = self.kept_services();
            return;
        }
        // Startup skips the services that are off, so the choice works after the next start of the TV.
        if !jobs::has_root(self.app) {
            log::info!("system: without the root helpers, {disable:?} end at the next start of the TV, and {enable:?} stay disabled");
            self.switch = Switch::default();
            self.services = self.kept_services();
            return;
        }
        if self.switch.attempts == ATTEMPTS {
            log::warn!("system: the TV did not turn off {disable:?} and turn on {enable:?}");
            installer::lost_root();
            self.switch = Switch::default();
            return;
        }
        self.switch.attempts += 1;
        self.switch.worker = Some(now);
        log::info!("system: turns off {disable:?} and turns on {enable:?}");
        self.start_worker("services", tizenforge_system_core::services::change(&disable, &enable));
        self.switch.ending = disable;
    }

    fn service_states(&self) -> Option<Vec<Service>> {
        let now = Instant::now();
        let helpers = jobs::has_root(self.app);
        services::states(&self.prefix, &self.off, &self.switch.ending, |app, facts| {
            let id = &app.application_id;
            let launched = self.launched.get(id).is_some_and(|at| now.saturating_duration_since(*at) < SERVICE_START);
            services::Facts {
                starts: launched || self.switch.start.contains(id) || self.is_kept(id),
                fails: self.keeper.fails(id, now),
                ends: helpers && self.switch.due.is_some(),
                no_root: services::declares_root(app) && installer::no_root(),
                ..facts
            }
        })
    }

    pub(super) fn send_services(&self, id: u64, remote: &RemotePort) {
        self.send(
            remote,
            match self.service_states() {
                Some(services) => encode(id, Response::Services(services)),
                None => error(id, "unavailable"),
            },
        );
    }

    /// The user must confirm a request of another app, and the end of a service that gives a warning.
    pub(super) fn ask_service(&mut self, id: u64, service: String, on: bool, remote: RemotePort) {
        let Some(states) = self.service_states() else {
            return self.send(&remote, error(id, "unavailable"));
        };
        let Some(state) = states.into_iter().find(|state| state.application_id == service && !state.required) else {
            return self.send(&remote, error(id, "invalid"));
        };
        if state.on == on {
            return self.send_services(id, &remote);
        }
        if remote.application_id == self.startup.settings && (on || !state.asks) {
            return self.set_service(id, &service, on, &remote);
        }
        self.ask(id, Question::Service(service, state.label, on), remote);
    }

    pub(super) fn set_service(&mut self, id: u64, service: &str, on: bool, remote: &RemotePort) {
        if let Err(e) = self.off.set(service, on) {
            log::warn!("system: cannot save the services: {e}");
            return self.send(remote, error(id, "unavailable"));
        }
        log::info!("system: {} turned {service} {}", remote.application_id, if on { "on" } else { "off" });
        self.keeper.forget(service);
        self.switch.start.retain(|other| other != service);
        if on {
            self.switch.start.push(service.into());
        }
        self.compare_services();
        self.send_services(id, remote);
    }

    /// The kernel tells about the end of a service. This also looks for the services that ended before the watch.
    pub(super) fn find_ended_services(&mut self) {
        let now = Instant::now();
        for id in self.ended.take() {
            log::info!("system: {id} ended");
            self.service_ended(&id);
        }
        if now < self.services_at {
            return;
        }
        self.services_at = now + IDLE;
        for id in &self.services {
            if self.ended.watches(id) {
                continue;
            }
            match ApplicationManager::running_application(id) {
                Ok(Some(running)) => {
                    if let Err(e) = self.ended.watch(self.app, id, running.process_id) {
                        log::warn!("system: no watch of {id}: {e}");
                    }
                }
                Ok(None) => self.keeper.ended(id, self.version(id), now),
                Err(_) => {}
            }
        }
    }

    pub(super) fn service_ended(&mut self, id: &str) {
        if self.is_kept(id) {
            self.keeper.ended(id, self.version(id), Instant::now());
        }
    }

    pub(super) fn start_service(&mut self, id: &str) {
        self.services_at = self.services_at.min(Instant::now() + SERVICE_START);
        self.launched.insert(id.into(), Instant::now());
        match tizenforge_system_boot::start_service(self.app, id) {
            Ok(launch) => log::info!("system: {launch:?} starts {id}"),
            Err(e) => log::warn!("system: cannot start {id}: {e}"),
        }
    }

    pub(super) fn restart_services(&mut self) {
        for id in self.keeper.take(Instant::now()) {
            // Another tool can start the service first, and an uninstall also ends it.
            if ApplicationManager::is_running(&id).unwrap_or(true) || !self.is_kept(&id) {
                continue;
            }
            log::warn!("system: {id} does not run, so the service starts it");
            self.start_service(&id);
        }
    }
}

fn unmounts_on_start(change: PackageEventType) -> bool {
    matches!(change, PackageEventType::Update | PackageEventType::Uninstall)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_or_uninstall_unmounts_the_old_code_at_start() {
        assert!(unmounts_on_start(PackageEventType::Update));
        assert!(unmounts_on_start(PackageEventType::Uninstall));
        assert!(!unmounts_on_start(PackageEventType::Install));
        assert!(!unmounts_on_start(PackageEventType::Move));
        assert!(!unmounts_on_start(PackageEventType::ClearData));
    }
}
