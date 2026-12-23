//! The requests to TizenForge System and its answers.
use crate::screen::{Command, Screen};
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_client::{Request, Response, SystemClient, SystemOption};

const ANSWER: Duration = Duration::from_secs(5);
/// The user can need time for a question of System.
const QUESTION: Duration = Duration::from_secs(85);
/// The time between two reads of the services.
const READ: Duration = Duration::from_secs(2);
/// The same time while a service starts or ends.
const READ_CHANGE: Duration = Duration::from_millis(500);

pub struct Link {
    client: SystemClient,
    /// The package of System, which is also the package of this app.
    system: String,
    /// The requests without an answer, and the end of the wait.
    pending: Vec<(u64, Sent, Instant)>,
    read: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Read(Request),
    Change(Command),
}

impl Link {
    pub fn new(app: &Application) -> tizenforge_app::Result<Link> {
        Ok(Link { client: SystemClient::new(app, app.package_id())?, system: app.package_id().into(), pending: Vec::new(), read: None })
    }

    fn sent(&mut self, id: tizenforge_app::Result<u64>, sent: Sent, wait: Duration) {
        match id {
            Ok(id) => self.pending.push((id, sent, Instant::now() + wait)),
            // The port does not exist while the service starts, so the next read tries again.
            Err(e) => log::warn!("settings: {sent:?}: {e}"),
        }
    }

    fn ask(&mut self, request: Request) {
        let id = self.client.send(request);
        self.sent(id, Sent::Read(request), ANSWER);
    }

    /// Reads all values again, for example after another app was in front.
    pub fn refresh(&mut self) {
        self.ask(Request::Home);
        self.ask(Request::Options);
        self.ask(Request::Time);
        self.read = None;
    }

    pub fn step(&mut self, screen: &mut Screen) {
        for command in screen.commands() {
            let id = match &command {
                Command::Service(id, on) => self.client.set_service(id, *on),
                Command::Home(id) => self.client.set_home_app(id),
                Command::Time(servers) => self.client.set_time_servers(servers),
            };
            if id.is_err() {
                fail(screen, &command, "unavailable");
            }
            self.sent(id, Sent::Change(command), QUESTION);
        }
        let now = Instant::now();
        let late: Vec<_> = self.pending.extract_if(.., |(_, _, end)| *end <= now).collect();
        for (_, sent, _) in late {
            log::warn!("settings: no answer to {sent:?}");
            match sent {
                Sent::Change(command) => {
                    fail(screen, &command, "timeout");
                    self.refresh();
                }
                Sent::Read(Request::Services) => screen.silent(true),
                Sent::Read(_) => {}
            }
        }
        let waits = self.pending.iter().any(|(_, sent, _)| *sent == Sent::Read(Request::Services));
        if !waits && self.read.is_none_or(|at| at <= now) {
            self.read = Some(now + if screen.changes() { READ_CHANGE } else { READ });
            self.ask(Request::Services);
            // The result of the synchronization comes later.
            if screen.time_waits() {
                self.ask(Request::Time);
            }
        }
    }

    pub fn event(&mut self, event: &Event, screen: &mut Screen) {
        let Some((id, response)) = self.client.response(event) else { return };
        let Some(at) = self.pending.iter().position(|(pending, _, _)| *pending == id) else { return };
        let (_, sent, _) = self.pending.remove(at);
        screen.silent(false);
        match (sent, response) {
            (_, Response::Services(services)) => {
                let app = |id: &str| tizenforge_packages::ApplicationManager::installed_application(id).ok().flatten();
                let flag = |id: &str| app(id).is_some_and(|app| app.is_on_boot);
                screen.set_helpers(app(&format!("{}.root.services", self.system)).is_some());
                let off = services.iter().filter(|service| !service.on && service.running);
                screen.set_by_tv(off.map(|service| service.application_id.clone()).filter(|id| flag(id)).collect());
                screen.set_services(services);
            }
            (Sent::Read(_), Response::Home { application_id }) => {
                // An older answer must not replace a new choice of the user.
                if !self.pending.iter().any(|(_, sent, _)| matches!(sent, Sent::Change(Command::Home(_)))) {
                    screen.set_home(application_id);
                }
            }
            (_, Response::Options(options)) => {
                // The Home key service works only while Startup is the Home app of the TV.
                let startup = tizenforge_packages::HomeApp::current().is_ok_and(|home| home.ends_with(".startup"));
                let keys = || format!("{}.root.keys", self.system);
                let runs = || tizenforge_packages::ApplicationManager::is_running(&keys()).unwrap_or(false);
                screen.set_hold(startup && runs() && options.contains(&(SystemOption::HomeKey, true)));
            }
            (Sent::Change(_), Response::Time { servers, last }) => screen.set_time(servers, last),
            (Sent::Read(_), Response::Time { servers, last }) => {
                if !self.pending.iter().any(|(_, sent, _)| matches!(sent, Sent::Change(Command::Time(_)))) {
                    screen.set_time(servers, last);
                }
            }
            (Sent::Change(command), Response::Error(code)) => {
                fail(screen, &command, &code);
                self.refresh();
            }
            (sent, Response::Error(code)) => log::warn!("settings: {sent:?}: {code}"),
            _ => {}
        }
    }
}

fn fail(screen: &mut Screen, command: &Command, code: &str) {
    match command {
        Command::Service(id, _) => screen.service_failed(id, code),
        Command::Home(_) => screen.home_failed(code),
        Command::Time(_) => screen.time_failed(code),
    }
}
