//! Renders the TizenForge app on the desktop. The real screen runs with a small System, and each scene of a scene file
//! gives one PNG file.
// The preview has no TV, so some functions of the screen have no caller here.
#![allow(dead_code)]

slint::include_modules!();
use App as AppRow;
use Service as ServiceRow;

#[path = "../../crates/tizenforge-system-settings/src/pictures.rs"]
mod pictures;
#[path = "../../crates/tizenforge-system-settings/src/screen.rs"]
mod screen;

mod controls {
    pub fn play(_: tizenforge_system::UiSound) {}
}

use screen::{Command, Key, Screen};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tizenforge_system_client::{Service as State, ServiceReason, ServiceState, TimeSync};

struct Scene {
    name: String,
    settings: Vec<String>,
    keys: Vec<String>,
}

/// Obeys the commands of the screen as System does.
struct System {
    services: Vec<State>,
    cancel: bool,
    /// A process that starts or ends needs time.
    slow: bool,
}

const BRAND: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../crates/tizenforge-system-settings/icon.png");
// The icons of the packages come from the repositories beside this one. Without them, a letter shows.
const LAUNCHER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../launcher/icon.png");
const FIREWALL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../firewall/icon.png");
const SSHD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../sshd/icon.png");

fn start(scene: &Scene, screen: &mut Screen) -> System {
    let service = |id: &str, label: &str, icon: &str| State {
        application_id: id.into(),
        label: label.into(),
        icon: icon.into(),
        on: true,
        state: ServiceState::Running,
        reason: None,
        root: !icon.is_empty(),
        required: false,
        asks: false,
    };
    let mut system = System {
        services: vec![
            State { required: true, root: false, ..service("io.tf.system", "System Service", BRAND) },
            State { required: true, ..service("io.tf.system.root", "System Service", BRAND) },
            service("io.tf.firewall", "Firewall Service", FIREWALL), service("io.tf.sshd.root", "SSH Service", SSHD),
        ],
        cancel: false,
        slow: false,
    };
    let names = [
        "Aptoide TV", "ARD Mediathek", "Aurora Store", "F-Droid", "Jellyfin", "Moonfin", "Moonlight", "NewPipe", "TizenBrew", "Wholphin",
        "An app with a name that is much too long for one line of the list",
    ];
    let mut apps: Vec<screen::App> =
        names.iter().map(|name| screen::App { id: format!("org.{name}"), label: (*name).into(), icon: PathBuf::new() }).collect();
    for (id, label, icon) in [
        ("io.tf.launcher", "Launcher", LAUNCHER),
        ("com.samsung.tv.csfs", "Samsung Home", ""),
        ("org.example.projectivy", "Projectivy Launcher", ""),
    ] {
        apps.push(screen::App { id: id.into(), label: label.into(), icon: icon.into() });
    }
    screen.set_apps(apps);
    let mut hold = true;
    let mut sync = TimeSync { at: 1, server: "pool.ntp.org".into(), result: Ok(12) };
    for line in &scene.settings {
        match line.split_once(' ').unwrap_or((line, "")) {
            ("home", id) => screen.set_home(id.into()),
            ("many", _) => system.services.extend((0..9).map(|i| service(&format!("s{i}"), &format!("Example Service {i}"), ""))),
            ("stopped", _) => {
                (system.services[2].state, system.services[2].reason) = (ServiceState::Failed, Some(ServiceReason::KeepsStopping));
                (system.services[3].state, system.services[3].reason) = (ServiceState::Failed, Some(ServiceReason::NoRoot));
            },
            // The TV has no root helpers, and the user turned Firewall off.
            ("no-root", _) => {
                system.services.remove(1);
                system.services[1].on = false;
                system.services[1].reason = Some(ServiceReason::UntilRestart);
            },
            ("none", _) => system.services.truncate(2),
            ("cancel", _) => system.cancel = true,
            // The TV has no root helpers, and it starts Firewall itself.
            ("autostart", _) => {
                system.services.remove(1);
                system.services[1].on = false;
                system.services[1].reason = Some(ServiceReason::StartedByTv);
            }
            ("slow", _) => system.slow = true,
            ("off", _) => {
                system.services[3].on = false;
                system.services[3].state = ServiceState::Stopped;
            }
            ("no-time", _) => sync.result = Err("timed out".into()),
            ("no-hold", _) => hold = false,
            ("silent", _) => {
                screen.silent(true);
                return system;
            }
            _ => panic!("the setting {line} is unknown"),
        }
    }
    screen.set_hold(hold);
    screen.set_time(vec!["pool.ntp.org".into()], Some(sync));
    screen.set_services(system.services.clone());
    system
}

impl System {
    fn step(&mut self, screen: &mut Screen) {
        for command in screen.commands() {
            match command {
                Command::Home(id) => screen.set_home(id),
                Command::Time(servers) => screen.set_time(servers, None),
                Command::Service(id, _) if self.cancel => screen.service_failed(&id, "cancelled"),
                Command::Service(id, on) => {
                    self.services.iter_mut().filter(|service| service.application_id == id).for_each(|service| {
                        service.on = on;
                        service.state = match (self.slow, on) {
                            (true, true) => ServiceState::Starting,
                            (true, false) => ServiceState::Stopping,
                            (false, true) => ServiceState::Running,
                            (false, false) => ServiceState::Stopped,
                        };
                    });
                    screen.service_changed(&id);
                    screen.set_services(self.services.clone());
                }
            }
        }
    }
}

struct Run {
    scenes: Vec<Scene>,
    out: PathBuf,
    scene: usize,
    step: usize,
    shown: Option<(AppWindow, Screen, System)>,
    wait: Instant,
}

impl Run {
    /// Does one step when the time of the step before it has passed.
    fn tick(&mut self) {
        if let Some((_, screen, system)) = &mut self.shown {
            system.step(screen);
            screen.tick();
        }
        if Instant::now() < self.wait {
            return;
        }
        let pause = |ms| Instant::now() + Duration::from_millis(ms);
        let Some(scene) = self.scenes.get(self.scene) else {
            slint::quit_event_loop().unwrap();
            return;
        };
        let Some((ui, screen, _)) = &mut self.shown else {
            let ui = AppWindow::new().unwrap();
            let mut screen = Screen::new(ui.clone_strong(), "io.tf.launcher".into());
            let system = start(scene, &mut screen);
            ui.show().unwrap();
            self.shown = Some((ui, screen, system));
            self.step = 0;
            self.wait = pause(400);
            return;
        };
        let step = self.step;
        self.step += 1;
        if let Some(name) = scene.keys.get(step) {
            self.wait = pause(60);
            let key = match name.as_str() {
                "up" => Key::Up,
                "down" => Key::Down,
                "left" => Key::Left,
                "right" => Key::Right,
                "ok" => Key::Ok,
                "back" => Key::Back,
                _ => panic!("the key {name} is unknown"),
            };
            screen.key(key, false);
        } else if step == scene.keys.len() {
            // Wait for the animations.
            self.wait = pause(500);
        } else {
            let file = self.out.join(format!("{}.png", scene.name));
            let picture = ui.window().take_snapshot().unwrap();
            image::save_buffer(&file, picture.as_bytes(), picture.width(), picture.height(), image::ColorType::Rgba8).unwrap();
            println!("{}", file.display());
            ui.hide().unwrap();
            self.shown = None;
            self.scene += 1;
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, scenes, out, only @ ..] = &arguments[..] else {
        eprintln!("use: settings-preview <scene file> <out folder> [scene name...]");
        std::process::exit(2);
    };
    let words = |text: &str, split: fn(char) -> bool| -> Vec<String> {
        text.split(split).map(|word| word.trim().to_string()).filter(|word| !word.is_empty()).collect()
    };
    let scenes: Vec<Scene> = std::fs::read_to_string(scenes)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| {
            let parts: Vec<&str> = line.split('|').map(str::trim).collect();
            let [name, settings, keys] = parts[..] else { panic!("the scene line needs three parts: {line}") };
            Scene { name: name.into(), settings: words(settings, |c| c == ';'), keys: words(keys, char::is_whitespace) }
        })
        .filter(|scene| only.is_empty() || only.contains(&scene.name))
        .collect();
    std::fs::create_dir_all(out).unwrap();
    let run = RefCell::new(Run { scenes, out: PathBuf::from(out), scene: 0, step: 0, shown: None, wait: Instant::now() });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(20), move || run.borrow_mut().tick());
    slint::run_event_loop_until_quit().unwrap();
}
