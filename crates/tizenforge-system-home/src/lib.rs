//! The Home app state of the TV and its change, with a rollback. The service uses it, and the home-control helper uses it
//! over the SDB loopback without root.
pub mod worker;

use tizenforge_packages::HomeApp;
use tizenforge_system::Vconf;

const HOME: &str = "db/appfw/home_appid";
const AUTO: &str = "db/menu/smart_hub/ontvsetting/auto_start";
const COLD: &str = "db/appfw/is_root_cold_boot";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub operation: String,
    home: String,
    auto: i32,
    cold: i32,
}

impl State {
    fn matches(&self, target: &str) -> bool {
        let custom = target != HomeApp::SAMSUNG;
        self.operation == target && self.home == target && self.auto == i32::from(custom) && (!custom || self.cold == 2)
    }
}

pub trait Settings {
    fn read(&self) -> Result<State, String>;
    fn set(&self, target: &str) -> Result<(), String>;
    fn restore(&self, state: &State) -> Result<(), String>;
}

pub struct Tv;

fn text(error: tizenforge_app::Error) -> String {
    error.to_string()
}

impl Settings for Tv {
    fn read(&self) -> Result<State, String> {
        // Require a complete snapshot before writing. Without one, a partial change cannot be undone.
        Ok(State {
            operation: HomeApp::current().map_err(text)?,
            home: Vconf::get(HOME).map_err(text)?.ok_or(HOME)?,
            auto: Vconf::get(AUTO).map_err(text)?.ok_or(AUTO)?,
            cold: Vconf::get(COLD).map_err(text)?.ok_or(COLD)?,
        })
    }

    fn set(&self, target: &str) -> Result<(), String> {
        HomeApp::set(target).map_err(text)
    }

    fn restore(&self, state: &State) -> Result<(), String> {
        // AUL may also update the settings, so restore the saved keys last.
        let operation = HomeApp::set_operation(&state.operation);
        let home = Vconf::set(HOME, state.home.as_str());
        let auto = Vconf::set(AUTO, state.auto);
        let cold = Vconf::set(COLD, state.cold);
        operation.and(home).and(auto).and(cold).map_err(text)
    }
}

/// The Home app of the snapshot.
pub fn current(settings: &impl Settings) -> Result<String, String> {
    settings.read().map(|state| state.operation)
}

pub fn change(settings: &impl Settings, target: &str) -> Result<(), &'static str> {
    let before = settings.read().map_err(|e| {
        log::warn!("Home snapshot failed: {e}");
        "unavailable"
    })?;
    if before.matches(target) {
        return Ok(());
    }
    let result = settings.set(target);
    let after = settings.read();
    if result.is_ok() && after.as_ref().is_ok_and(|s| s.matches(target)) {
        return Ok(());
    }
    if let Err(e) = result {
        log::warn!("Home update failed: {e}");
    }
    if after.as_ref() != Ok(&before) {
        let restored = settings.restore(&before);
        if restored.is_err() || settings.read().as_ref() != Ok(&before) {
            log::error!("Home rollback could not be verified");
            return Err("rollback_failed");
        }
    }
    Err("update_failed")
}

pub mod simulation {
    use super::*;
    use std::cell::{Cell, RefCell};
    pub fn state(name: &str) -> State {
        State { operation: name.into(), home: name.into(), auto: i32::from(name != HomeApp::SAMSUNG), cold: 2 }
    }

    #[derive(Default)]
    pub struct Fake {
        pub current: RefCell<Option<State>>,
        pub writes: Cell<usize>,
        pub partial: bool,
        pub broken_restore: bool,
    }

    impl Fake {
        pub fn samsung() -> Self {
            Self { current: RefCell::new(Some(state(HomeApp::SAMSUNG))), ..Default::default() }
        }
    }

    impl Settings for Fake {
        fn read(&self) -> Result<State, String> {
            self.current.borrow().clone().ok_or_else(|| "missing".into())
        }
        fn set(&self, target: &str) -> Result<(), String> {
            self.writes.set(self.writes.get() + 1);
            let mut next = state(target);
            if self.partial {
                next.cold = 1;
            }
            self.current.replace(Some(next));
            Ok(())
        }
        fn restore(&self, previous: &State) -> Result<(), String> {
            if !self.broken_restore {
                self.current.replace(Some(previous.clone()));
            }
            Ok(())
        }
    }
}
