//! The watch of the Home app, which Tizen does not start again after a crash.
use super::change::Change;
use super::{ATTEMPTS, BOOT_WINDOW, Owner};
use crate::watch;
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_app::AppControl;
use tizenforge_packages::{AppState, ApplicationManager, HomeApp};
use tizenforge_system::Display;
use tizenforge_system_core::install::tile;
use tizenforge_system_core::keys::take_escape;
use tizenforge_system_core::uptime;
use tizenforge_system_install::Places;
use tizenforge_system_protocol::Request;

pub(super) const LAST_HOME: &str = "home-app";
/// The TV picture behind all apps and the system notifications are in front, but the user did not open them.
const OVERLAYS: [&str; 2] = ["org.tizen.tv-viewer", "com.samsung.tv.notification-app"];
/// Startup opens the Home app a few seconds after the boot, and AMD starts the services about 30 seconds after it.
const BOOT_GRACE: Duration = Duration::from_secs(60);
const BOOT_MIN_WAIT: Duration = Duration::from_secs(15);
/// The time that the chosen Home app gets to come to the front before Samsung Home.
const BOOT_RETRY: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(60);

/// The app that was the Home app last, or the default. The tile of Samsung Home uses it.
pub(super) fn last_home(dir: &Path, default: &str) -> String {
    std::fs::read_to_string(dir.join(LAST_HOME))
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && installed(id))
        .unwrap_or_else(|| default.into())
}

pub(super) struct Fallback {
    pub(super) at: Instant,
    pub(super) attempts: u32,
}

/// The app in front that the user opened, other than `except`.
pub(super) fn front_app(except: &str) -> tizenforge_app::Result<Option<String>> {
    let apps = ApplicationManager::running_applications()?;
    Ok(apps
        .into_iter()
        .filter(|app| app.state == AppState::Foreground)
        .map(|app| app.application_id)
        .find(|app| !OVERLAYS.contains(&app.as_str()) && app != except))
}

/// An error of the query is not a removal.
pub(super) fn installed(id: &str) -> bool {
    !matches!(ApplicationManager::installed_application(id), Ok(None))
}

impl Owner<'_> {
    /// The Home app that the user sees, when it is not Samsung Home.
    pub(super) fn custom_home(&self) -> Option<String> {
        self.startup.current().ok().filter(|home| home != HomeApp::SAMSUNG)
    }

    /// None for a package of the TV, and sometimes while the TV installs the app.
    pub(super) fn version(&self, id: &str) -> watch::Version {
        let package = ApplicationManager::installed_application(id).ok()??.package_id;
        let folder = Places::tv(self.app.package_id()).apps.join(package);
        folder.metadata().ok()?.modified().ok()
    }

    pub(super) fn home_ended(&mut self, id: &str, now: Instant) {
        // Tizen ends apps in standby and starts no Home there.
        let on = Display::is_on().unwrap_or(false);
        if !on || !self.startup.current().is_ok_and(|home| home == id) {
            return;
        }
        if take_escape(&self.dir, uptime()) {
            log::info!("system: the user held Home to end {id}");
            self.watch.reset();
        } else {
            self.watch.ended(now);
        }
    }

    /// Tizen can end the Home app before this service starts, and the watch never sees that end.
    pub(super) fn check_start(&mut self) {
        // Startup opens the Home app at boot. It can crash before its own fallback, so a later check looks again.
        if self.startup.is_home() {
            let uptime = uptime();
            if uptime < BOOT_WINDOW {
                self.boot = Some((Instant::now() + BOOT_GRACE.saturating_sub(uptime).max(BOOT_MIN_WAIT), 0));
            }
            return;
        }
        let now = Instant::now();
        let on = Display::is_on().unwrap_or(false);
        let Some(home) = self.custom_home() else {
            return;
        };
        let running = || ApplicationManager::is_running(&home).unwrap_or(true);
        if let Some(watch::Step::Reopen) = self.watch.start(now, self.version(&home), on, running) {
            log::warn!("system: the Home app {home} did not run at the start");
            self.open_home(&home);
        }
    }

    /// Opens the chosen Home app when no app is in front some time after a boot with Startup, and Samsung Home when
    /// that also shows nothing.
    pub(super) fn check_boot(&mut self) {
        let Some((at, step)) = self.boot else {
            return;
        };
        if Instant::now() < at {
            return;
        }
        self.boot = None;
        if !Display::is_on().unwrap_or(false) {
            return;
        }
        match front_app(&self.startup.id) {
            Ok(None) => {}
            Ok(Some(_)) => return,
            Err(e) => return log::warn!("system: cannot read the running apps: {e}"),
        }
        let home =
            if step == 0 { self.startup.current().unwrap_or_else(|_| self.startup.default.clone()) } else { HomeApp::SAMSUNG.into() };
        log::warn!("system: no Home app is in front after the boot, so the service opens {home}");
        if let Err(e) = AppControl::new(home.as_str()).send_launch_request_async(self.app) {
            log::warn!("system: cannot open {home}: {e}");
        }
        if step == 0 {
            self.boot = Some((Instant::now() + BOOT_RETRY, 1));
        }
    }

    /// Tizen does not start a Home app again after a crash.
    pub(super) fn check_home(&mut self) {
        let now = Instant::now();
        if self.watch.due().is_none_or(|at| at > now) {
            return;
        }
        // Another tool can select another Home app after the end, and then nothing must open.
        let Some(home) = self.custom_home() else {
            return self.watch.reset();
        };
        let running = || ApplicationManager::is_running(&home).unwrap_or(true);
        match self.watch.step(now, self.version(&home), running) {
            None => {}
            // The user can leave a normal app, so its end is no crash.
            Some(_) if watch::is_plain(&self.dir, &home) => {
                self.watch.reset();
                let launcher = &self.startup.launcher;
                let next = if installed(launcher) { launcher.as_str() } else { HomeApp::SAMSUNG };
                log::info!("system: the Home app {home} ended, so {next} opens");
                self.open_home(next);
            }
            Some(watch::Step::Reopen) => {
                log::warn!("system: the Home app {home} ended");
                self.open_home(&home);
            }
            Some(watch::Step::FallBack) => {
                log::warn!("system: the Home app {home} ended too often");
                self.fallback = Some(Fallback { at: now, attempts: 0 });
            }
        }
    }

    pub(super) fn fall_back(&mut self) {
        let Some(fallback) = &mut self.fallback else {
            return;
        };
        if self.pending.is_some() || Instant::now() < fallback.at {
            return;
        }
        if fallback.attempts == ATTEMPTS {
            self.fallback = None;
            return;
        }
        fallback.attempts += 1;
        fallback.at = Instant::now() + RETRY;
        self.start(Change { id: 0, home: Request::UseSamsung, target: String::new(), fallback: true }, None);
    }

    /// Asks the root worker to add the previous Home app to the app bar of Samsung Home.
    pub(super) fn add_tile(&self, home: &str) {
        if !installed(home) {
            return;
        }
        log::info!("system: the root worker adds a Samsung Home tile for {home}");
        self.start_worker("install", tile(home));
    }

    /// Opens a Home app, but never on top of an app that the user watches.
    pub(super) fn open_home(&self, id: &str) {
        match front_app(id) {
            Ok(None) => {
                if let Err(e) = AppControl::new(id).send_launch_request_async(self.app) {
                    log::warn!("system: cannot open {id}: {e}");
                }
            }
            Ok(Some(app)) => log::info!("system: {app} is in front, so {id} stays closed"),
            Err(e) => log::warn!("system: cannot read the running apps: {e}"),
        }
    }
}
