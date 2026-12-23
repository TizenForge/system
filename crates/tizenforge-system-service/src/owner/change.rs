//! A change of the Home app, which a worker runs.
use super::Owner;
use super::home::{LAST_HOME, last_home};
use super::request::error;
use crate::{installer, watch};
use std::time::{Duration, Instant};
use tizenforge_app::messages::RemotePort;
use tizenforge_app::{AppControlReplyResult, Bundle, LaunchId};
use tizenforge_packages::{ApplicationManager, HomeApp};
use tizenforge_system_core::files::write_atomic;
use tizenforge_system_core::root_id;
use tizenforge_system_home::worker;
use tizenforge_system_protocol::{Request, Response, decode, encode};

/// The entry of the Home worker in the root package.
const HOME: &str = "home";
const WORKER_TIMEOUT: Duration = Duration::from_secs(15);

/// One accepted Home change. A worker runs it, and the reply follows its end.
#[derive(Debug, PartialEq)]
pub(super) struct Change {
    pub(super) id: u64,
    pub(super) home: Request,
    /// The app that `UseLauncher` selects. It is empty for the other requests.
    pub(super) target: String,
    /// No client waits. Samsung Home replaces a Home app that crashes.
    pub(super) fallback: bool,
    /// The change uses the redirect without root, so its end keeps the redirect.
    pub(super) redirected: bool,
}

pub(super) struct Pending {
    pub(super) change: (Change, Option<RemotePort>),
    pub(super) launch: LaunchId,
    /// The app ID of the worker.
    pub(super) worker: String,
    pub(super) result: Option<Result<Response, String>>,
    /// The worker was running at one poll. Before that, AMD can report it as not running.
    pub(super) seen: bool,
    pub(super) deadline: Instant,
}

/// The worker must report the app that the request selects.
pub(super) fn verified(target: &str, op: Request, response: Response) -> Response {
    match (&response, op) {
        (Response::Home { .. }, Request::Home) => response,
        (Response::Home { application_id }, Request::UseLauncher) if application_id == target => response,
        (Response::Home { application_id }, Request::UseSamsung) if application_id == HomeApp::SAMSUNG => response,
        (Response::Error(_), _) => response,
        _ => Response::Error("unavailable".into()),
    }
}

impl Owner<'_> {
    /// Launches the worker, or saves the choice for Startup when the TV opens Startup as its Home app.
    pub(super) fn start(&mut self, change: Change, remote: Option<RemotePort>) {
        if self.pending.is_some() {
            return self.finish((change, remote), Err("busy".into()));
        }
        if change.home == Request::UseSamsung {
            self.leaving = self.custom_home();
        }
        // The smoke package only simulates the change, so its worker must run.
        let by_startup = change.home != Request::Home && option_env!("TF_SYSTEM_CHECK").is_none() && self.startup.is_home();
        if by_startup {
            let id = if change.home == Request::UseSamsung { HomeApp::SAMSUNG.into() } else { change.target.clone() };
            let result = match self.startup.choose(&id) {
                Ok(()) => {
                    log::info!("system: Startup opens {id} as the Home app");
                    Ok(Response::Home { application_id: id })
                }
                Err(e) => {
                    log::warn!("system: cannot save the Home app {id}: {e}");
                    Err("unavailable".into())
                }
            };
            return self.finish((change, remote), result);
        }
        // The smoke package only simulates the change, so it must not write the redirect.
        if option_env!("TF_SYSTEM_CHECK").is_some() {
            let result = match change.home {
                Request::Home => {
                    self.startup.current().map(|application_id| Response::Home { application_id }).map_err(|_| "unavailable".into())
                }
                Request::UseLauncher => Ok(Response::Home { application_id: change.target.clone() }),
                Request::UseSamsung => Ok(Response::Home { application_id: HomeApp::SAMSUNG.into() }),
                _ => Err("unavailable".into()),
            };
            return self.finish((change, remote), result);
        }
        if !installer::expects_root(self.app) {
            return self.redirect((change, remote));
        }
        let worker = root_id(self.app.package_id(), HOME);
        self.run_worker(worker, (change, remote));
    }

    /// Changes the Home app without root. It writes the boot keys, so the TV boots to the chosen app. It also sets
    /// the redirect, so the Home key opens the chosen app until root sets the operation default. The owner cannot
    /// write the operation default, so the boot keys are the whole boot change.
    fn redirect(&mut self, (mut change, remote): (Change, Option<RemotePort>)) {
        let target = match change.home {
            Request::UseSamsung => None,
            Request::UseLauncher => Some(change.target.as_str()),
            _ => return self.finish((change, remote), Err("unavailable".into())),
        };
        // Write the boot keys first. Without them the TV boots to the old app, and the redirect cannot fix that.
        // The owner can write these keys, so this needs no root. BootKeys reads, writes and rolls back.
        if let Err(code) = tizenforge_system_home::change(&tizenforge_system_home::BootKeys, target.unwrap_or(HomeApp::SAMSUNG)) {
            log::warn!("system: cannot write the Home boot keys: {code}");
            return self.finish((change, remote), Err(code.into()));
        }
        let result = match self.startup.set_redirect(target) {
            Ok(()) => {
                change.redirected = true;
                self.redirect = target.map(str::to_string);
                self.front = None;
                log::info!("system: boot opens {0}, and the redirect opens {0} on the Home key", target.unwrap_or(HomeApp::SAMSUNG));
                Ok(Response::Home { application_id: target.unwrap_or(HomeApp::SAMSUNG).into() })
            }
            Err(e) => {
                log::warn!("system: cannot save the Home redirect: {e}");
                Err("unavailable".into())
            }
        };
        self.finish((change, remote), result);
    }

    fn run_worker(&mut self, worker: String, (change, remote): (Change, Option<RemotePort>)) {
        match worker::launch(self.app, &worker, change.id, change.home, &change.target) {
            Ok(launch) => {
                log::info!("system: {launch:?} runs {:?} in {worker}", change.home);
                self.pending = Some(Pending {
                    change: (change, remote),
                    launch,
                    worker,
                    result: None,
                    seen: false,
                    deadline: Instant::now() + WORKER_TIMEOUT,
                });
            }
            Err(e) => {
                log::warn!("system: worker launch failed: {e}");
                self.finish((change, remote), Err("unavailable".into()));
            }
        }
    }

    pub(super) fn worker_replied(&mut self, request: LaunchId, result: AppControlReplyResult, data: &Bundle) {
        let Some(p) = self.pending.as_mut().filter(|p| p.launch == request) else {
            return;
        };
        log::info!("system: {request:?} worker replied {result:?}");
        let change = &p.change.0;
        if result != AppControlReplyResult::Succeeded {
            // The worker ended without an answer.
            p.seen = true;
            return;
        }
        p.result = Some(match decode(data) {
            Some((id, response)) if id == change.id => match verified(&change.target, change.home, response) {
                Response::Error(code) => Err(code),
                response => Ok(response),
            },
            _ => Err("unavailable".into()),
        });
        // The worker cannot write this log file, and dlog loses its lines within minutes.
        if let Some(Err(code)) = &p.result {
            log::warn!("system: {request:?} worker failed: {code}");
        }
    }

    pub(super) fn check_worker(&mut self) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        // Tizen can reject the next launch until this instance exits, so answer after teardown.
        // A worker that exits without a reply failed, for example when its root bootstrap fails.
        let running = ApplicationManager::is_running(&p.worker).ok();
        p.seen |= running == Some(true);
        let exited = running == Some(false) && (p.seen || p.result.is_some());
        if !exited && Instant::now() < p.deadline {
            return;
        }
        let p = self.pending.take().expect("pending is set");
        let Some(result) = p.result else {
            let code = if exited { "unavailable" } else { "timeout" };
            log::warn!("system: {:?} worker gave no reply: {code}", p.launch);
            return self.worker_failed(p, code);
        };
        // The root worker undid its change, so the redirect can open the selected app instead.
        let package = self.app.package_id();
        if p.worker == root_id(package, HOME) && result.as_ref().is_err_and(|code| code == "update_failed") {
            log::warn!("system: the root worker cannot change Home, so the redirect takes over");
            return self.redirect(p.change);
        }
        self.finish(p.change, result);
    }

    /// A worker gave no answer. Without root access, the redirect selects the Home app. After a timeout, the first
    /// worker can still run.
    pub(super) fn worker_failed(&mut self, p: Pending, code: &str) {
        let package = self.app.package_id();
        if code != "timeout" && p.worker == root_id(package, HOME) && installer::lost_root() {
            log::info!("system: the root worker got no root access, so the redirect takes over");
            return self.redirect(p.change);
        }
        self.finish(p.change, Err(code.into()));
    }

    pub(super) fn finish(&mut self, (change, remote): (Change, Option<RemotePort>), result: Result<Response, String>) {
        if result.is_ok() && change.home == Request::UseLauncher {
            let file = self.dir.join(LAST_HOME);
            if let Err(e) = write_atomic(&file, &change.target) {
                log::warn!("system: cannot save the Home app: {e}");
            }
            // An app that asks for itself is a launcher. The user can also select an app that is none.
            let plain =
                change.target != self.startup.launcher && remote.as_ref().is_some_and(|remote| remote.application_id != change.target);
            watch::set_plain(&self.dir, plain.then_some(change.target.as_str()));
        }
        if result.is_ok() && change.home != Request::Home {
            // A change through the root worker replaces an old redirect.
            if !change.redirected && self.startup.redirect().is_some() {
                if let Err(e) = self.startup.set_redirect(None) {
                    log::warn!("system: cannot clear the Home redirect: {e}");
                }
                self.redirect = None;
                self.front = None;
            }
            let fell_back = change.fallback;
            watch::set_fell_back(&self.dir, fell_back);
            self.watch.reset();
            self.fallback = None;
            if fell_back {
                self.open_home(HomeApp::SAMSUNG);
            }
            // The smoke package only simulates the change, so it must not touch the real Samsung Home.
            if change.home == Request::UseSamsung && option_env!("TF_SYSTEM_CHECK").is_none() {
                let home = self.leaving.take();
                self.add_tile(&home.unwrap_or_else(|| last_home(&self.dir, &self.startup.default)));
            }
        }
        let Some(remote) = remote else {
            match result {
                Ok(_) => log::info!("system: Samsung Home is the Home app"),
                Err(code) => log::warn!("system: the fallback failed: {code}"),
            }
            return;
        };
        let reply = match result {
            Ok(response) => encode(change.id, response),
            Err(code) => error(change.id, &code),
        };
        self.send(&remote, reply);
    }
}
