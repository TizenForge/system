//! The TizenForge app: the Home app and the services that start with the TV. TizenForge System makes the changes.
use link::Link;
use screen::{App, Key, Screen};
use slint::platform::Key as SlintKey;
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::RefCell;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tizenforge_app::{Application, Event};
use tizenforge_packages::{ApplicationComponentType, ApplicationManager, HomeApp};

mod controls;
mod link;
mod pictures;
mod screen;

// Slint generates this code.
#[allow(clippy::todo)]
mod ui {
    slint::include_modules!();
}
use ui::{App as AppRow, AppWindow, Picture, Service as ServiceRow};

tizenforge_app::app_main!(main);

const FONTS: [&str; 2] = ["LexendDeca-Regular.ttf", "LexendDeca-SemiBold.ttf"];
const STEP: Duration = Duration::from_millis(100);

/// The firmware marks about 170 apps as visible, but a person can use only these. The launcher has the same names.
const TV_APPS: [(&str, &str); 5] = [
    (HomeApp::SAMSUNG, "Samsung Home"),
    ("com.samsung.tv.store", "Apps"),
    ("com.samsung.tv.cobalt-yt", "YouTube"),
    ("com.samsung.tv.mycontents", "My Contents"),
    ("org.tizen.emanual-app", "E-Manual"),
];

thread_local! {
    static STATE: RefCell<Option<(Screen, Link)>> = const { RefCell::new(None) };
}

/// Runs `f` with the state on the thread of the event loop.
fn with(f: impl FnOnce(&mut Screen, &mut Link)) {
    STATE.with_borrow_mut(|state| {
        if let Some((screen, link)) = state {
            f(screen, link);
        }
    });
}

fn key(text: &str) -> Option<Key> {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    [
        (SlintKey::UpArrow, Key::Up),
        (SlintKey::DownArrow, Key::Down),
        (SlintKey::LeftArrow, Key::Left),
        (SlintKey::RightArrow, Key::Right),
        (SlintKey::Return, Key::Ok),
        (SlintKey::Escape, Key::Back),
    ]
    .into_iter()
    .find_map(|(k, key)| (char::from(k) == c).then_some(key))
}

/// The icons of the apps in the system image are pictures of the Tizen SDK, such as the word TIZEN.
fn placeholder(icon: &Path) -> bool {
    icon.starts_with("/usr/apps") || icon.starts_with("/usr/share/icons")
}

/// The apps with a window that can be the Home app.
fn apps(own_package: &str) -> Vec<App> {
    let apps = ApplicationManager::installed_applications().unwrap_or_else(|e| {
        log::error!("settings: installed apps: {e}");
        Vec::new()
    });
    let window = |kind| {
        !matches!(kind, Some(ApplicationComponentType::Service | ApplicationComponentType::Widget | ApplicationComponentType::Watch))
    };
    let mut apps: Vec<App> = apps
        .into_iter()
        .filter(|app| !app.is_no_display && app.package_id != own_package && window(app.component_type))
        .filter_map(|app| {
            let known = TV_APPS.iter().find(|(id, _)| *id == app.application_id).map(|(_, name)| *name);
            if app.is_preload && known.is_none() {
                return None;
            }
            let label = match known {
                Some(name) => name.into(),
                None if app.label.trim().is_empty() => app.application_id.clone(),
                None => app.label,
            };
            let icon = if app.is_preload && placeholder(&app.icon_path) { PathBuf::new() } else { app.icon_path };
            Some(App { id: app.application_id, label, icon })
        })
        .collect();
    // The TV can hide Samsung Home in the app list, but it is always a way back.
    if !apps.iter().any(|app| app.id == HomeApp::SAMSUNG) {
        apps.push(App { id: HomeApp::SAMSUNG.into(), label: "Samsung Home".into(), icon: PathBuf::new() });
    }
    apps
}

fn main(app: &Application) -> Result<(), Box<dyn Error>> {
    let fonts = FONTS.map(|name| app.directory_info().resource.join("fonts").join(name).display().to_string());
    // SAFETY: no other thread of this process reads or writes the environment yet.
    unsafe { std::env::set_var("SLINT_FONT_PATH", fonts.join(":")) };
    tizenforge_slint::init(app)?;
    let package = app.package_id().to_string();
    let prefix = package.strip_suffix(".system").ok_or("expected <prefix>.system")?;
    let ui = AppWindow::new()?;
    ui.on_key(|text, repeat| {
        if let Some(key) = key(&text) {
            with(|screen, link| {
                screen.key(key, repeat);
                link.step(screen);
            });
        }
    });
    ui.on_server(|text| {
        with(|screen, link| {
            screen.server(&text);
            link.step(screen);
        });
    });
    let mut screen = Screen::new(ui.clone_strong(), format!("{prefix}.launcher"));
    let mut link = Link::new(app)?;
    screen.set_apps(apps(&package));
    link.refresh();
    link.step(&mut screen);
    STATE.set(Some((screen, link)));
    tizenforge_slint::on_app_event(move |event| {
        with(|screen, link| {
            if matches!(event, Event::Resume) {
                screen.set_apps(apps(&package));
                link.refresh();
            }
            link.event(event, screen);
        });
    });
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, STEP, || {
        with(|screen, link| {
            screen.tick();
            link.step(screen);
        });
    });
    ui.run()?;
    STATE.set(None);
    Ok(())
}
