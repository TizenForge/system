//! The Home app state of the TV and its change, with a rollback.
//!
//! The change has two parts. The boot keys select the Home app at the next boot. The owner user can write them,
//! so [`Scope::BootKeys`] needs no root and no SDK user. The operation default selects the Home key target, and
//! only root can write it, so [`Scope::Full`] needs root. Without root, `BootKeys` only gives the boot back to Samsung Home.
pub mod worker;

use tizenforge_packages::{ApplicationManager, HomeApp};
use tizenforge_system::Vconf;

const HOME: &str = "db/appfw/home_appid";
const AUTO: &str = "db/menu/smart_hub/ontvsetting/auto_start";
const COLD: &str = "db/appfw/is_root_cold_boot";
/// With 0, the TV opens live TV at its start, so [`HomeApp::set_boot_keys`] writes 1 for each app.
const AUTO_ON: i32 = 1;

/// The value that [`HomeApp::set_boot_keys`] writes. Samsung Home needs the early start.
fn cold_boot(target: &str) -> i32 {
    if target == HomeApp::SAMSUNG { 1 } else { 2 }
}

/// How much of the Home change a writer can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Only the boot keys. The owner writes these without root. The Home key still opens the old app.
    BootKeys,
    /// The boot keys and the operation default. Needs root.
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub operation: String,
    home: String,
    auto: i32,
    cold: i32,
}

impl State {
    /// True when the boot keys already select `target`. The operation default is not part of this check, because
    /// the owner cannot change it, so a boot-key writer must not block on it.
    fn boot_matches(&self, target: &str) -> bool {
        self.home == target && self.auto == AUTO_ON && self.cold == cold_boot(target)
    }

    /// True when the boot keys and the operation default all select `target`.
    fn matches(&self, target: &str) -> bool {
        self.boot_matches(target) && self.operation == target
    }
}

pub trait Settings {
    fn read(&self) -> Result<State, String>;
    fn set(&self, target: &str) -> Result<(), String>;
    fn restore(&self, state: &State) -> Result<(), String>;
    /// What this writer can change. A `BootKeys` writer leaves the operation default alone on set and restore.
    fn scope(&self) -> Scope;
}

pub struct Tv;

/// Writes only the boot keys. The owner service and the no-root CLI helper use this. It never touches the
/// operation default, so it works without root.
pub struct BootKeys;

fn text(error: tizenforge_app::Error) -> String {
    error.to_string()
}

fn read_state() -> Result<State, String> {
    // Require a complete snapshot before writing. Without one, a partial change cannot be undone.
    Ok(State {
        operation: HomeApp::current().map_err(text)?,
        home: Vconf::get(HOME).map_err(text)?.ok_or(HOME)?,
        auto: Vconf::get(AUTO).map_err(text)?.ok_or(AUTO)?,
        cold: Vconf::get(COLD).map_err(text)?.ok_or(COLD)?,
    })
}

fn restore_boot_keys(state: &State) -> tizenforge_app::Result<()> {
    let home = Vconf::set(HOME, state.home.as_str());
    let auto = Vconf::set(AUTO, state.auto);
    let cold = Vconf::set(COLD, state.cold);
    home.and(auto).and(cold)
}

impl Settings for Tv {
    fn read(&self) -> Result<State, String> {
        read_state()
    }

    fn set(&self, target: &str) -> Result<(), String> {
        HomeApp::set(target).map_err(text)
    }

    fn restore(&self, state: &State) -> Result<(), String> {
        // AUL may also update the settings, so restore the saved keys last.
        let operation = HomeApp::set_operation(&state.operation);
        operation.and(restore_boot_keys(state)).map_err(text)
    }

    fn scope(&self) -> Scope {
        Scope::Full
    }
}

impl Settings for BootKeys {
    fn read(&self) -> Result<State, String> {
        read_state()
    }

    fn set(&self, target: &str) -> Result<(), String> {
        if ApplicationManager::installed_application(target).map_err(text)?.is_none() {
            return Err("not_installed".into());
        }
        HomeApp::set_boot_keys(target).map_err(text)
    }

    fn restore(&self, state: &State) -> Result<(), String> {
        restore_boot_keys(state).map_err(text)
    }

    fn scope(&self) -> Scope {
        Scope::BootKeys
    }
}

/// The Home app of the snapshot.
pub fn current(settings: &impl Settings) -> Result<String, String> {
    settings.read().map(|state| state.operation)
}

pub fn change(settings: &impl Settings, target: &str) -> Result<(), &'static str> {
    // A boot-key writer cannot change the operation default, so it judges the change by the boot keys alone. A full
    // writer judges by all keys, including the operation default.
    let done = |state: &State| match settings.scope() {
        Scope::BootKeys => state.boot_matches(target),
        Scope::Full => state.matches(target),
    };
    let before = settings.read().map_err(|e| {
        log::warn!("Home snapshot failed: {e}");
        "unavailable"
    })?;
    if done(&before) {
        return Ok(());
    }
    let result = settings.set(target);
    let after = settings.read();
    if result.is_ok() && after.as_ref().is_ok_and(done) {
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
        State { operation: name.into(), home: name.into(), auto: AUTO_ON, cold: cold_boot(name) }
    }

    #[derive(Default)]
    pub struct Fake {
        pub current: RefCell<Option<State>>,
        pub writes: Cell<usize>,
        pub partial: bool,
        pub broken_restore: bool,
        /// When true, the writer sets only the boot keys and leaves the operation default, as the owner does.
        pub boot_only: bool,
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
                next.cold = 0;
            }
            if self.boot_only {
                // The owner cannot change the operation default, so it keeps the old one.
                next.operation = self.current.borrow().as_ref().map_or_else(|| target.into(), |s| s.operation.clone());
            }
            self.current.replace(Some(next));
            Ok(())
        }
        fn restore(&self, previous: &State) -> Result<(), String> {
            if !self.broken_restore {
                let keep_operation = self.boot_only;
                let mut back = previous.clone();
                if keep_operation {
                    back.operation = self.current.borrow().as_ref().map_or(back.operation.clone(), |s| s.operation.clone());
                }
                self.current.replace(Some(back));
            }
            Ok(())
        }
        fn scope(&self) -> Scope {
            if self.boot_only { Scope::BootKeys } else { Scope::Full }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::simulation::{Fake, state};
    use super::*;

    const LAUNCHER: &str = "org.example.launcher";

    /// A full writer changes every key, and the change is done only when the operation default matches too.
    #[test]
    fn a_full_change_sets_the_operation_default() {
        let fake = Fake::samsung();
        assert_eq!(change(&fake, LAUNCHER), Ok(()));
        let now = fake.current.borrow().clone().unwrap();
        assert_eq!(now, state(LAUNCHER), "the operation default and the boot keys all change");
        assert_eq!(fake.writes.get(), 1);
    }

    /// A boot-key writer changes the boot keys but keeps the operation default, and the change still counts as done.
    #[test]
    fn a_boot_key_change_keeps_the_operation_default() {
        let fake = Fake { boot_only: true, ..Fake::samsung() };
        assert_eq!(change(&fake, LAUNCHER), Ok(()));
        let now = fake.current.borrow().clone().unwrap();
        assert_eq!(now.home, LAUNCHER, "the boot key changes");
        assert_eq!(now.auto, 1);
        assert_eq!(now.cold, 2);
        assert_eq!(now.operation, HomeApp::SAMSUNG, "the owner cannot change the operation default");
        assert_eq!(fake.writes.get(), 1);
    }

    /// The platform crate writes these values for Samsung Home. Another expectation makes each return to it fail.
    #[test]
    fn a_return_to_samsung_home_accepts_the_written_boot_keys() {
        let fake = Fake { boot_only: true, ..Fake::samsung() };
        fake.set(LAUNCHER).unwrap();
        assert_eq!(change(&fake, HomeApp::SAMSUNG), Ok(()));
        let now = fake.current.borrow().clone().unwrap();
        assert_eq!((now.home.as_str(), now.auto, now.cold), (HomeApp::SAMSUNG, 1, 1));
    }

    /// A boot-key writer does not rewrite when the boot keys already select the target, even though the operation
    /// default still points at the old app. Without this, each poll would write again.
    #[test]
    fn a_boot_key_change_is_idempotent_on_the_boot_keys() {
        let fake = Fake { boot_only: true, ..Fake::samsung() };
        fake.set(LAUNCHER).unwrap();
        assert_eq!(fake.writes.get(), 1);
        assert_eq!(change(&fake, LAUNCHER), Ok(()), "the boot keys already match");
        assert_eq!(fake.writes.get(), 1, "no second write");
    }

    /// A failed boot-key change rolls the boot keys back and leaves the operation default alone.
    #[test]
    fn a_failed_boot_key_change_rolls_the_boot_keys_back() {
        let fake = Fake { boot_only: true, partial: true, ..Fake::samsung() };
        assert_eq!(change(&fake, LAUNCHER), Err("update_failed"));
        let now = fake.current.borrow().clone().unwrap();
        assert_eq!(now.home, HomeApp::SAMSUNG, "the boot keys are back");
        assert_eq!(now.operation, HomeApp::SAMSUNG);
    }

    /// A failed boot-key change with a broken rollback reports the rollback failure.
    #[test]
    fn a_broken_rollback_is_reported() {
        let fake = Fake { boot_only: true, partial: true, broken_restore: true, ..Fake::samsung() };
        assert_eq!(change(&fake, LAUNCHER), Err("rollback_failed"));
    }
}
