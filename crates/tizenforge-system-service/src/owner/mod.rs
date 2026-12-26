//! The owner service. It answers the requests of the apps, watches the Home app and starts the workers.
mod boot;
mod change;
mod home;
mod question;
mod redirect;
mod request;

use crate::ask::Asking;
use crate::clock::Clock;
use crate::ended::Ended;
use crate::off::Off;
use crate::{ask, close, installer, jobs, services, watch};
use boot::Switch;
use change::{Change, Pending};
use home::Fallback;
pub use request::{Action, dispatch};
use request::{error, is_client};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_app::messages::{Message, MessagePort, RemotePort};
use tizenforge_app::{AppControlReplyResult, AppControlResult, Application, Bundle, Event};
use tizenforge_packages::{ApplicationManager, HomeApp, PackageEventState, PackageManager, PackagesEvent};
use tizenforge_system_core::startup::Startup;
use tizenforge_system_core::{clock, uptime, usb};
use tizenforge_system_install::{Places, is_wrapper};
use tizenforge_system_protocol::{InstallRequest, PORT, Response, decode_request, encode};

const IDLE: Duration = Duration::from_secs(60);
/// The boot check runs only when this service starts in this time after the boot.
const BOOT_WINDOW: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_millis(100);
// The root bootstrap of the worker fails while tizenforge holds an SDB connection, so a later attempt can pass.
const ATTEMPTS: u32 = 3;

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let prefix = app.application_id().strip_suffix(".system").ok_or("expected <prefix>.system")?;
    let prefix = prefix.to_string();
    let dir = app.directory_info().data;
    let started = Instant::now();
    let port = MessagePort::new(app, PORT, false)?;
    ask::clear(&dir);
    log::info!("system: ready on {PORT}");
    let usb = usb::readable(Path::new(usb::SYS));
    log::info!("system: watches {usb} USB interfaces");
    let startup = Startup::new(app.package_id(), &dir);
    let redirect = startup.redirect().filter(|_| HomeApp::current().is_ok_and(|home| home == HomeApp::SAMSUNG));
    let mut owner = Owner {
        app,
        port,
        startup,
        redirect,
        front: None,
        leaving: None,
        jobs: jobs::Jobs::new(&dir, uptime() >= BOOT_WINDOW),
        dir,
        asking: None,
        pending: None,
        watch: watch::HomeWatch::default(),
        fallback: None,
        installation: None,
        boot: None,
        clock: Clock::default(),
        keeper: services::Keeper::default(),
        launched: HashMap::new(),
        ended: Ended::default(),
        services: Vec::new(),
        services_at: Instant::now(),
        off: Off::load(&app.directory_info().data),
        // The smoke package must not change the services of the TV.
        switch: Switch { due: option_env!("TF_SYSTEM_CHECK").is_none().then(Instant::now), ..Switch::default() },
        prefix,
    };
    // The service must also work when the TV refuses the watch.
    let _apps = ApplicationManager::watch(app).inspect_err(|e| log::warn!("system: no watch of the Home app: {e}"));
    let _packages = PackageManager::watch(app).inspect_err(|e| log::warn!("system: no watch of the packages: {e}"));
    owner.check_start();
    owner.check_services();
    while !app.stopped() {
        let since_boot = clock::since_boot();
        for entry in owner.jobs.take(Path::new(usb::SYS), Instant::now(), since_boot) {
            if entry == "time" {
                owner.clock.worker_starts(&owner.dir, since_boot);
            }
            owner.start_worker(entry, Bundle::default());
        }
        // The smoke package must not change the start of the TV.
        if option_env!("TF_SYSTEM_CHECK").is_none() {
            owner.clock.check(&owner.dir, since_boot);
        }
        owner.check_home();
        owner.check_boot();
        owner.check_redirect();
        owner.switch_services();
        owner.find_ended_services();
        owner.restart_services();
        owner.fall_back();
        owner.check_answer();
        installer::ask(app, &owner.dir, &mut owner.installation);
        installer::root_request(app, &owner.dir, &mut owner.installation);
        for event in app.wait(owner.wait())? {
            match event {
                Event::Terminate => return Ok(()),
                Event::MessageReceived(message) => {
                    if owner.install(&message) {
                        continue;
                    }
                    let action = dispatch(&message, started.elapsed(), &owner.dir, &owner.startup);
                    if let Some(action) = action {
                        owner.act(action, message.remote);
                    }
                }
                Event::LaunchReply { request, result: AppControlReplyResult::AppStarted, .. } => {
                    log::info!("system: {request:?} worker started")
                }
                Event::LaunchReply { request, result, reply } => owner.worker_replied(request, result, &reply.extra_data),
                Event::LaunchResult { result: AppControlResult::None, .. } => {}
                Event::LaunchResult { request, result } if result != AppControlResult::None => {
                    if let Some(asking) = &mut owner.asking
                        && !asking.launch_failed(request)
                    {
                        owner.refuse();
                    }
                    installer::launch_failed(app, &owner.dir, &mut owner.installation, request);
                    if let Some(p) = owner.pending.take_if(|p| p.launch == request) {
                        log::warn!("system: {request:?} launch failed {result:?}");
                        owner.worker_failed(p, "unavailable");
                    } else {
                        log::warn!("system: {request:?} gave {result:?}");
                    }
                }
                event => match PackagesEvent::from_event(&event) {
                    Some(PackagesEvent::ApplicationLaunched(app)) if owner.custom_home().as_ref() == Some(&app.application_id) => {
                        owner.watch.launched(Instant::now());
                    }
                    Some(PackagesEvent::ApplicationTerminated(ended)) => {
                        owner.home_ended(&ended.application_id, Instant::now());
                        owner.service_ended(&ended.application_id);
                        // An Android app can leave processes.
                        if is_wrapper(&Places::tv(app.package_id()).apps, &ended.package_id) {
                            owner.start_worker("reap", Bundle::default());
                        }
                    }
                    Some(
                        PackagesEvent::ApplicationDisabled { application_id, .. }
                        | PackagesEvent::ApplicationEnabled { application_id, .. },
                    ) if owner.custom_home().as_ref() == Some(application_id) => {
                        owner.watch.reset();
                    }
                    Some(PackagesEvent::PackageChanged(change)) if change.state == PackageEventState::Completed => {
                        owner.package_changed(change.event_type);
                    }
                    Some(PackagesEvent::PackageChanged(change)) if change.state == PackageEventState::Started => {
                        owner.package_changing(change.event_type, &change.package_id);
                    }
                    _ => {}
                },
            }
        }
        owner.check_worker();
    }
    Ok(())
}

struct Owner<'a> {
    app: &'a Application,
    port: MessagePort,
    startup: Startup,
    /// The app that the redirect service opens in place of Samsung Home, without root.
    redirect: Option<String>,
    /// The app in front at the last poll of the redirect service.
    front: Option<String>,
    /// The Home app at the start of a change to Samsung Home.
    leaving: Option<String>,
    dir: std::path::PathBuf,
    /// The user decides about this request.
    asking: Option<Asking>,
    pending: Option<Pending>,
    watch: watch::HomeWatch,
    fallback: Option<Fallback>,
    installation: Option<installer::Started>,
    /// The check for a Home app after a boot with Startup, and the number of checks that were done.
    boot: Option<(Instant, u8)>,
    jobs: jobs::Jobs,
    clock: Clock,
    keeper: services::Keeper,
    /// The last start of each service by this service.
    launched: HashMap<String, Instant>,
    ended: Ended,
    /// The services to keep running, and the time of the next check for ended ones.
    services: Vec<String>,
    services_at: Instant,
    off: Off,
    switch: Switch,
    prefix: String,
}

impl Owner<'_> {
    fn wait(&self) -> Duration {
        let now = Instant::now();
        if let Some(p) = &self.pending {
            return p.deadline.saturating_duration_since(now).min(POLL);
        }
        if self.asking.is_some() {
            return POLL;
        }
        let fallback = self.fallback.as_ref().map(|f| f.at);
        // The root worker reports through a file, and a wait for the user starts there.
        let idle = if self.installation.is_some() || installer::requested(&self.dir) { POLL } else { IDLE };
        let boot = self.boot.map(|(at, _)| at);
        let wait = [fallback, self.watch.due(), boot, self.keeper.due(), self.switch.due, Some(self.services_at), Some(self.jobs.due())]
            .into_iter()
            .flatten()
            .map(|at| at.saturating_duration_since(now))
            .fold(idle, Duration::min);
        if self.redirect.is_some() { wait.min(redirect::POLL) } else { wait }
    }

    /// Without the root helpers, the work stays undone.
    fn start_worker(&self, entry: &str, data: Bundle) {
        if !jobs::has_root(self.app) {
            return;
        }
        match jobs::start(self.app, entry, data) {
            Ok(launch) => log::info!("system: {launch:?} starts {entry}"),
            Err(e) => log::warn!("system: cannot start {entry}: {e}"),
        }
    }

    /// True for a request about an installation. It runs beside a Home change.
    fn install(&mut self, message: &Message) -> bool {
        let Some(request) = InstallRequest::decode(&message.data).filter(|_| is_client(message)) else {
            return false;
        };
        let Some((id, _)) = decode_request(&message.data) else {
            return true;
        };
        let caller = message.remote.application_id.as_str();
        let right = installer::right(caller, &self.startup.launcher, &Places::tv(self.app.package_id()).apps);
        let reply = installer::handle(self.app, &self.dir, &mut self.installation, (caller, right), id, request);
        self.send(&message.remote, reply);
        true
    }

    fn act(&mut self, action: Action, remote: RemotePort) {
        match action {
            Action::Reply(data) => self.send(&remote, data),
            Action::Worker(id, op, target) => self.start(Change { id, home: op, target, fallback: false, redirected: false }, Some(remote)),
            Action::Ask(id, question) => self.ask(id, question, remote),
            Action::SetTime(id, servers) => self.set_time(id, &servers, &remote),
            Action::Close(id, target, pid) => self.close(id, &target, pid, &remote),
            Action::Services(id) => self.send_services(id, &remote),
            Action::SetService(id, service, on) => self.ask_service(id, service, on, remote),
        }
    }

    fn close(&self, id: u64, target: &str, pid: u32, remote: &RemotePort) {
        let home = self.startup.current().ok();
        let reply = match close::request(self.app, &remote.application_id, &self.startup.launcher, home.as_deref(), target, pid) {
            Ok(()) => encode(id, Response::Closing { application_id: target.into() }),
            Err(code) => error(id, code),
        };
        self.send(remote, reply);
    }

    fn send(&self, remote: &RemotePort, reply: Bundle) {
        if let Err(e) = self.port.send(&reply, remote) {
            log::warn!("system: reply failed: {e}");
        }
    }
}
