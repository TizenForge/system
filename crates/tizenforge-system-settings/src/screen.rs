//! The state of the window: the Home app, the time server, the services and the list of the choices.
use crate::pictures::Pictures;
use crate::{AppRow as AppData, AppWindow, ServiceRow as ServiceData, controls};
use slint::{Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tizenforge_packages::HomeApp;
use tizenforge_system::UiSound;
use tizenforge_system_client::{Service, TimeSync, valid_time_server};

/// A service can need this time to start or to end after a change.
const CHANGE: Duration = Duration::from_secs(20);
/// The service rows on the screen.
const VIEW: usize = 8;
const PITCH: f32 = 92.0;
/// The heading above the other apps.
const HEADING: f32 = 72.0;
/// The height for the app list that no edge covers.
const LIST: f32 = 730.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
}

/// The time servers that the user can choose, with their owners.
const TIME: [(&str, &str); 3] = [
    ("pool.ntp.org", "NTP Pool (pool.ntp.org)"),
    ("time.cloudflare.com", "Cloudflare (time.cloudflare.com)"),
    ("time.google.com", "Google (time.google.com)"),
];

/// The part of the window with the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Home,
    Clock,
    Services,
}

/// The open list of the apps, or of the time servers.
struct Choosing {
    time: bool,
    rows: Vec<App>,
    /// The first row below the heading.
    first: usize,
    index: usize,
}

/// A request to TizenForge System.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Service(String, bool),
    Home(String),
    Time(Vec<String>),
}

/// An app that can be the Home app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub label: String,
    pub icon: PathBuf,
}

/// A change that System did not finish yet.
struct Change {
    on: bool,
    since: Instant,
}

pub struct Screen {
    ui: AppWindow,
    /// The Launcher of the site.
    launcher: String,
    pictures: Pictures,
    /// `None` before the first answer of System.
    services: Option<Vec<Service>>,
    changes: HashMap<String, Change>,
    /// The services that are off, but that the TV itself starts at boot.
    by_tv: Vec<String>,
    /// The root helpers are on the TV. Without them, nothing ends a service that the user turns off.
    helpers: bool,
    home: Option<String>,
    apps: Vec<App>,
    /// A long press of Home opens Samsung Home.
    hold: bool,
    /// `None` before the first answer of System.
    servers: Option<Vec<String>>,
    sync: Option<TimeSync>,
    focus: Focus,
    index: usize,
    top: usize,
    choosing: Option<Choosing>,
    /// The user types a server.
    typing: bool,
    scroll: f32,
    problem: String,
    service_rows: Rc<VecModel<ServiceData>>,
    app_rows: Rc<VecModel<AppData>>,
    commands: Vec<Command>,
}

/// A change that this app did not request, or that the user confirmed on the question: a service starts or ends.
fn begins(old: &Service, new: &Service) -> Option<bool> {
    match (new.on, new.running) {
        (true, false) if old.running || !old.on => Some(true),
        (false, true) if old.on => Some(false),
        _ => None,
    }
}

const BY_TV: &str = "The TV starts this service itself, and only root can change that. To finish, install it again from your PC with tizenforge install --no-autostart. Its data stays.";

/// The text beside the switch. `change` is the state that the service gets now.
fn state(service: &Service, change: Option<bool>, by_tv: bool) -> &'static str {
    match (change, service.on, service.running) {
        (Some(true), ..) => "Starting",
        (Some(false), ..) => "Stopping",
        (None, true, true) => "Running",
        (None, true, false) => "Not running",
        (None, false, true) if by_tv => "The TV starts it",
        // Without the root helpers, the service runs until the next start of the TV.
        (None, false, true) => "Off after a restart",
        (None, false, false) => "",
    }
}

/// The current app, the launcher, Samsung Home, and then the other apps in the order of `apps`.
fn order(apps: &[App], current: Option<&str>, launcher: &str) -> (Vec<App>, usize) {
    let mut first: Vec<App> = Vec::new();
    for id in current.into_iter().chain([launcher, HomeApp::SAMSUNG]) {
        if let Some(app) = apps.iter().find(|app| app.id == id).filter(|app| !first.contains(app)) {
            first.push(app.clone());
        }
    }
    let count = first.len();
    first.extend(apps.iter().filter(|app| !first[..count].contains(app)).cloned().collect::<Vec<_>>());
    (first, count)
}

/// What sets the clock of the TV, and the text below it.
fn clock(servers: &[String], last: Option<&TimeSync>) -> (String, &'static str) {
    let Some(first) = servers.first() else { return ("No time server".into(), "Nothing corrects the clock") };
    match last {
        Some(TimeSync { server, result: Ok(_), .. }) => (server.clone(), "Time server"),
        Some(TimeSync { result: Err(_), .. }) => (first.clone(), "No answer yet"),
        None => (first.clone(), "Time server"),
    }
}

/// The list of the time servers. The ID of a row is its list with one server on each line, and the last row has none.
fn times(servers: &[String]) -> Choosing {
    let mut rows: Vec<App> = TIME.iter().map(|(id, label)| App { id: (*id).into(), label: (*label).into(), ..App::default() }).collect();
    let current = servers.join("\n");
    if !current.is_empty() && !rows.iter().any(|row| row.id == current) {
        rows.insert(0, App { id: current.clone(), label: servers.join(", "), ..App::default() });
    }
    rows.push(App { label: "Another server".into(), ..App::default() });
    let index = rows.iter().position(|row| row.id == current).filter(|_| !current.is_empty()).unwrap_or(0);
    Choosing { time: true, first: rows.len(), rows, index }
}

impl Screen {
    pub fn new(ui: AppWindow, launcher: String) -> Screen {
        let mut screen = Screen {
            ui,
            launcher,
            pictures: Pictures::new(),
            services: None,
            changes: HashMap::new(),
            by_tv: Vec::new(),
            helpers: true,
            home: None,
            apps: Vec::new(),
            hold: false,
            servers: None,
            sync: None,
            focus: Focus::Home,
            index: 0,
            top: 0,
            choosing: None,
            typing: false,
            scroll: 0.0,
            problem: String::new(),
            service_rows: Rc::default(),
            app_rows: Rc::default(),
            commands: Vec::new(),
        };
        screen.ui.set_services(ModelRc::from(screen.service_rows.clone()));
        screen.ui.set_apps(ModelRc::from(screen.app_rows.clone()));
        screen.show();
        screen
    }

    pub fn commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.commands)
    }

    /// Tells if a service starts or ends now.
    pub fn changes(&self) -> bool {
        !self.changes.is_empty()
    }

    pub fn tick(&mut self) {
        let count = self.changes.len();
        self.changes.retain(|_, change| change.since.elapsed() < CHANGE);
        if self.pictures.step() || self.changes.len() != count {
            self.show();
        }
    }

    pub fn set_apps(&mut self, mut apps: Vec<App>) {
        apps.sort_by_cached_key(|app| (app.label.to_lowercase(), app.id.clone()));
        self.apps = apps;
        self.show();
    }

    pub fn set_time(&mut self, servers: Vec<String>, last: Option<TimeSync>) {
        (self.servers, self.sync) = (Some(servers), last);
        self.show();
    }

    /// Tells if no server answered yet.
    pub fn time_waits(&self) -> bool {
        self.servers.as_ref().is_some_and(|servers| !servers.is_empty()) && !self.sync.as_ref().is_some_and(|sync| sync.result.is_ok())
    }

    /// The text that the user typed.
    pub fn server(&mut self, text: &str) {
        let text = text.trim();
        if !valid_time_server(text) {
            controls::play(UiSound::Blocked);
            self.ui.set_server_hint("This is not a host name or an IP address.".into());
            return;
        }
        controls::play(UiSound::Select);
        (self.typing, self.choosing) = (false, None);
        self.use_servers(vec![text.into()]);
        self.show();
    }

    fn use_servers(&mut self, servers: Vec<String>) {
        if self.servers.as_ref() != Some(&servers) {
            (self.servers, self.sync) = (Some(servers.clone()), None);
            self.commands.push(Command::Time(servers));
        }
    }

    pub fn set_hold(&mut self, hold: bool) {
        self.hold = hold;
        self.show();
    }

    pub fn set_home(&mut self, id: String) {
        self.home = Some(id);
        self.show();
    }

    pub fn set_by_tv(&mut self, services: Vec<String>) {
        self.by_tv = services;
    }

    pub fn set_helpers(&mut self, helpers: bool) {
        self.helpers = helpers;
    }

    pub fn set_services(&mut self, services: Vec<Service>) {
        if self.focus == Focus::Services && services.iter().all(|service| service.required) {
            self.focus = Focus::Home;
        }
        // The selection stays on its service when the list changes.
        let selected = self.services.as_ref().and_then(|old| old.get(self.index)).map(|service| service.application_id.clone());
        if let Some(index) = services.iter().position(|service| Some(&service.application_id) == selected.as_ref()) {
            self.index = index;
        }
        let helpers = self.helpers;
        self.changes.retain(|id, change| {
            let waits = |service: &Service| service.on != change.on || (service.running != change.on && (change.on || helpers));
            services.iter().any(|service| service.application_id == *id && waits(service))
        });
        for new in &services {
            let old = self.services.iter().flatten().find(|old| old.application_id == new.application_id);
            if let Some(on) = old.and_then(|old| begins(old, new)).filter(|on| *on || helpers) {
                self.changes.entry(new.application_id.clone()).or_insert(Change { on, since: Instant::now() });
            }
        }
        self.services = Some(services);
        self.select(self.index);
        self.show();
    }

    /// The end of the request for a service. The user can also refuse it.
    pub fn service_failed(&mut self, id: &str, code: &str) {
        self.changes.remove(id);
        if code != "cancelled" {
            self.problem = format!("TizenForge System did not change the service ({code}).");
        }
        self.show();
    }

    pub fn home_failed(&mut self, code: &str) {
        self.problem = format!("TizenForge System did not change the Home app ({code}).");
        self.show();
    }

    pub fn time_failed(&mut self, code: &str) {
        self.problem = format!("TizenForge System did not change the time server ({code}).");
        self.show();
    }

    pub fn silent(&mut self, silent: bool) {
        const TEXT: &str = "TizenForge System does not answer.";
        if silent {
            self.problem = TEXT.into();
        } else if self.problem == TEXT {
            self.problem.clear();
        }
        self.show();
    }

    /// The required services are the first rows, and the focus skips them.
    fn select(&mut self, index: usize) {
        let count = self.services.as_ref().map_or(0, Vec::len);
        let first = self.services.iter().flatten().take_while(|service| service.required).count();
        self.index = index.max(first).min(count.saturating_sub(1));
        let above = if self.index == first { 0 } else { self.index };
        self.top = self.top.min(above).max((self.index + 1).saturating_sub(VIEW)).min(count.saturating_sub(VIEW));
    }

    pub fn key(&mut self, key: Key, repeat: bool) {
        if repeat && matches!(key, Key::Ok | Key::Back) {
            return;
        }
        let place = |s: &Screen| (s.focus, s.index, s.choosing.as_ref().map(|choosing| choosing.index));
        let before = place(self);
        let sound = match key {
            Key::Ok => {
                if self.press() {
                    UiSound::Select
                } else {
                    UiSound::Blocked
                }
            }
            _ => {
                self.move_focus(key);
                match key {
                    Key::Back => UiSound::Back,
                    _ if before != place(self) => UiSound::Move,
                    _ => UiSound::Blocked,
                }
            }
        };
        controls::play(sound);
        self.show();
    }

    fn move_focus(&mut self, key: Key) {
        if self.typing {
            self.typing = key != Key::Back;
            return;
        }
        if let Some(Choosing { rows, index, .. }) = &mut self.choosing {
            match key {
                Key::Up => *index = index.saturating_sub(1),
                Key::Down => *index = (*index + 1).min(rows.len().saturating_sub(1)),
                Key::Back => self.choosing = None,
                _ => {}
            }
            return;
        }
        let can_switch = self.services.iter().flatten().any(|service| !service.required);
        match key {
            Key::Back => _ = slint::quit_event_loop(),
            Key::Left if self.focus == Focus::Services => self.focus = Focus::Home,
            Key::Right if can_switch => self.focus = Focus::Services,
            Key::Up if self.focus == Focus::Services => self.select(self.index.saturating_sub(1)),
            Key::Down if self.focus == Focus::Services => self.select(self.index + 1),
            Key::Up => self.focus = Focus::Home,
            Key::Down if self.servers.is_some() => self.focus = Focus::Clock,
            _ => {}
        }
    }

    /// Gives false when OK does nothing now.
    fn press(&mut self) -> bool {
        self.problem.clear();
        if self.typing {
            return false;
        }
        if let Some(Choosing { time: true, rows, index, .. }) = &self.choosing {
            let id = rows[*index].id.clone();
            if id.is_empty() {
                let known = |server: &String| TIME.iter().any(|(id, _)| id == server);
                let own = self.servers.iter().flatten().next().filter(|server| !known(server));
                self.ui.set_server_text(own.cloned().unwrap_or_default().into());
                self.ui.set_server_hint(Default::default());
                self.typing = true;
            } else {
                self.choosing = None;
                self.use_servers(id.lines().map(String::from).collect());
            }
            return true;
        }
        if let Some(Choosing { rows, index, .. }) = self.choosing.take() {
            if let Some(app) = rows.get(index)
                && self.home.as_ref() != Some(&app.id)
            {
                self.home = Some(app.id.clone());
                self.commands.push(Command::Home(app.id.clone()));
            }
            return true;
        }
        if self.focus == Focus::Clock {
            let Some(servers) = &self.servers else { return false };
            self.scroll = 0.0;
            self.choosing = Some(times(servers));
            return true;
        }
        if self.focus == Focus::Home {
            let (rows, first) = order(&self.apps, self.home.as_deref(), &self.launcher);
            if self.home.is_none() || rows.is_empty() {
                return false;
            }
            self.scroll = 0.0;
            self.choosing = Some(Choosing { time: false, rows, first, index: 0 });
            return true;
        }
        let Some(service) = self.services.as_ref().and_then(|services| services.get(self.index)).filter(|service| !service.required) else {
            return false;
        };
        let id = service.application_id.clone();
        let on = !self.changes.get(&id).map_or(service.on, |change| change.on);
        // System asks before it turns off a service with a warning, so the switch must wait for the answer.
        if on || !service.asks {
            self.changes.insert(id.clone(), Change { on, since: Instant::now() });
        }
        self.commands.push(Command::Service(id, on));
        true
    }

    fn show(&mut self) {
        let ui = &self.ui;
        let home = self.home.as_ref().map(|id| {
            self.apps.iter().find(|app| app.id == *id).cloned().unwrap_or_else(|| App {
                id: id.clone(),
                label: id.clone(),
                ..App::default()
            })
        });
        if let Some(home) = &home {
            ui.set_home_name(home.label.as_str().into());
            ui.set_home_picture(self.pictures.get(&home.icon, &home.label));
        }
        ui.set_home_focused(self.focus == Focus::Home);
        ui.set_clock_focused(self.focus == Focus::Clock);
        if let Some(servers) = &self.servers {
            let (name, note) = clock(servers, self.sync.as_ref());
            ui.set_clock_name(name.into());
            ui.set_clock_note(note.into());
        }
        ui.set_typing(self.typing);
        let selected = self.services.as_ref().and_then(|services| services.get(self.index)).map(|service| &service.application_id);
        let by_tv = selected.is_some_and(|id| self.by_tv.contains(id) && !self.changes.contains_key(id));
        let text = if self.problem.is_empty() && self.focus == Focus::Services && by_tv { BY_TV } else { &self.problem };
        ui.set_problem(text.into());
        ui.set_note(match &self.services {
            Some(services) if services.iter().all(|service| service.required) => {
                "No other app has a service that starts with the TV.".into()
            }
            _ => Default::default(),
        });
        let rows: Vec<ServiceData> = self
            .services
            .iter()
            .flatten()
            .map(|service| {
                let change = self.changes.get(&service.application_id).map(|change| change.on);
                ServiceData {
                    name: service.label.as_str().into(),
                    picture: self.pictures.get(service.icon.as_ref(), &service.label),
                    on: change.unwrap_or(service.on),
                    state: state(service, change, self.by_tv.contains(&service.application_id)).into(),
                    busy: change.is_some(),
                    warn: change.is_none() && !service.running,
                    root: service.root,
                    required: service.required,
                }
            })
            .collect();
        update(&self.service_rows, rows);
        ui.set_index(self.index as i32);
        ui.set_top_row(self.top as i32);
        // The list keeps its rows while it fades out.
        ui.set_choosing(self.choosing.is_some());
        if let Some(Choosing { time, rows, first, index }) = &self.choosing {
            let (apps, first) = (rows, *first);
            let current = if *time { self.servers.as_ref().map(|servers| servers.join("\n")) } else { self.home.clone() };
            ui.set_choosing_time(*time);
            let y = |i: usize| i as f32 * PITCH + if i >= first { HEADING } else { 0.0 };
            let rows = apps.iter().enumerate().map(|(i, app)| AppData {
                name: app.label.as_str().into(),
                picture: self.pictures.get(&app.icon, &app.label),
                current: current.as_ref() == Some(&app.id),
                first_other: i == first,
                y: y(i),
            });
            update(&self.app_rows, rows.collect());
            let height = y(apps.len().saturating_sub(1)) + PITCH;
            self.scroll = if *index == 0 { 0.0 } else { self.scroll.min(y(*index)).max(y(*index) + PITCH - LIST) };
            ui.set_app_index(*index as i32);
            ui.set_apps_scroll(self.scroll);
            ui.set_apps_height(height);
            ui.set_hold(self.hold);
        }
    }
}

/// A row that stays keeps its element, and only its content changes.
fn update<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    while model.row_count() > rows.len() {
        model.remove(rows.len());
    }
    for (i, row) in rows.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == row => {}
            Some(_) => model.set_row_data(i, row),
            None => model.push(row),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_that_starts_again_never_shows_as_stopped() {
        let service = |on, running| Service {
            application_id: "a".into(),
            label: "A".into(),
            icon: String::new(),
            on,
            running,
            root: false,
            required: false,
            asks: false,
        };
        let (runs, starts, ends, off) = (service(true, true), service(true, false), service(false, true), service(false, false));
        assert_eq!(begins(&runs, &starts), Some(true));
        assert_eq!(begins(&ends, &starts), Some(true));
        assert_eq!(begins(&runs, &ends), Some(false));
        assert_eq!((begins(&starts, &starts), begins(&starts, &runs), begins(&ends, &off)), (None, None, None));
        assert_eq!(state(&runs, Some(true), false), "Starting", "the old process");
        assert_eq!(
            [&runs, &starts, &ends, &off].map(|service| state(service, None, false)),
            ["Running", "Not running", "Off after a restart", ""]
        );
        assert_eq!(state(&ends, None, true), "The TV starts it");
    }

    #[test]
    fn the_clock_shows_the_server_that_answered() {
        let servers = ["a.example.com".to_string(), "b.example.com".into()];
        let sync = |result| TimeSync { at: 1, server: "b.example.com".into(), result };
        assert_eq!(clock(&[], None).0, "No time server");
        assert_eq!(clock(&servers, None), ("a.example.com".into(), "Time server"));
        assert_eq!(clock(&servers, Some(&sync(Ok(5)))), ("b.example.com".into(), "Time server"));
        assert_eq!(clock(&servers, Some(&sync(Err("timed out".into())))), ("a.example.com".into(), "No answer yet"));
    }

    #[test]
    fn the_time_list_has_the_present_servers_once() {
        let ids = |servers: &[&str]| {
            let list = times(&servers.iter().map(|server| server.to_string()).collect::<Vec<_>>());
            (list.rows.into_iter().map(|row| row.id).collect::<Vec<_>>(), list.index)
        };
        let known = TIME.map(|(id, _)| id.to_string());
        assert_eq!(ids(&["time.google.com"]), ([known.as_slice(), &[String::new()]].concat(), 2));
        assert_eq!(ids(&[]).1, 0);
        let (rows, index) = ids(&["192.0.2.1", "192.0.2.2"]);
        assert_eq!((rows[0].as_str(), rows.len(), index), ("192.0.2.1\n192.0.2.2", 5, 0));
    }

    #[test]
    fn the_current_app_is_first_and_no_app_comes_twice() {
        let app = |id: &str| App { id: id.into(), ..App::default() };
        let apps = ["a", "launcher", HomeApp::SAMSUNG, "z"].map(app);
        let ids = |current| {
            let (apps, first) = order(&apps, current, "launcher");
            (apps.into_iter().map(|app| app.id).collect::<Vec<_>>(), first)
        };
        let expected = |ids: [&str; 4]| ids.map(String::from).to_vec();
        assert_eq!(ids(Some("z")), (expected(["z", "launcher", HomeApp::SAMSUNG, "a"]), 3));
        assert_eq!(ids(Some("launcher")), (expected(["launcher", HomeApp::SAMSUNG, "a", "z"]), 2));
        assert_eq!(ids(Some("gone")), (expected(["launcher", HomeApp::SAMSUNG, "a", "z"]), 2));
    }
}
