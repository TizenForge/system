use tizenforge_packages::HomeApp;
use tizenforge_system::Vconf;

const HOME: &str = "db/appfw/home_appid";
const AUTO: &str = "db/menu/smart_hub/ontvsetting/auto_start";
const COLD: &str = "db/appfw/is_root_cold_boot";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) operation: String,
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

pub(crate) trait Settings {
    fn read(&self) -> Result<State, String>;
    fn set(&self, target: &str) -> Result<(), String>;
    fn restore(&self, state: &State) -> Result<(), String>;
}

pub(crate) struct Tv;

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

pub(crate) fn change(settings: &impl Settings, target: &str) -> Result<(), &'static str> {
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

pub(crate) mod simulation {
    use super::*;
    use std::cell::{Cell, RefCell};
    pub(super) fn state(name: &str) -> State {
        State { operation: name.into(), home: name.into(), auto: i32::from(name != HomeApp::SAMSUNG), cold: 2 }
    }

    #[derive(Default)]
    pub(crate) struct Fake {
        pub(super) current: RefCell<Option<State>>,
        pub(super) writes: Cell<usize>,
        pub(super) partial: bool,
        pub(super) broken_restore: bool,
    }

    impl Fake {
        pub(crate) fn samsung() -> Self {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::{Action, dispatch};
    use std::time::Duration;
    use tizenforge_app::{
        Bundle,
        messages::{Message, RemotePort},
    };
    use tizenforge_system_protocol::{self as protocol, Request, Response};

    const LAUNCHER: &str = "io.github.tizenforge.launcher";
    const ANDROID: &str = "com.spocky.projengmenu";
    use super::simulation::{Fake, state};
    fn request(op: Request) -> Message {
        let mut data = Bundle::default();
        data.add("id", "42");
        data.add("op", op.name());
        Message { port_name: protocol::PORT.into(), remote: RemotePort::new(LAUNCHER, protocol::REPLIES, false), data }
    }
    fn reply(message: &Message, fake: &Fake) -> Option<Response> {
        let mut action = dispatch(
            message,
            Duration::from_secs(8),
            std::path::Path::new("."),
            &tizenforge_system_core::startup::Startup::new("io.github.tizenforge.system", std::path::Path::new(".")),
        )?;
        // The user accepts.
        if let Action::Ask(id, crate::ask::Question::Home(target)) = action {
            action = Action::Worker(id, Request::UseLauncher, target);
        }
        let data = match action {
            Action::Reply(data) => data,
            Action::Worker(id, op, target) => protocol::encode(
                id,
                match crate::worker::execute(
                    "io.github.tizenforge.system",
                    Some("io.github.tizenforge.system"),
                    op,
                    Some(target.as_str()).filter(|target| !target.is_empty()),
                    fake,
                ) {
                    Ok(application_id) => Response::Home { application_id },
                    Err(code) => Response::Error(code.into()),
                },
            ),
            Action::Ask(..) | Action::SetTime(..) | Action::Close(..) | Action::Services(..) | Action::SetService(..) => unreachable!(),
        };
        let (id, reply) = protocol::decode(&data)?;
        assert_eq!(id, 42);
        Some(reply)
    }

    #[test]
    fn status_does_not_depend_on_home_settings() {
        let mut message = request(Request::Status);
        message.remote.application_id = "io.github.tizenforge.checks".into();
        assert_eq!(
            reply(&message, &Fake::default()),
            Some(Response::Status {
                version: env!("CARGO_PKG_VERSION").into(),
                uptime_seconds: 8,
                can_change_home: true,
                home_fallback: false,
            })
        );
    }

    #[test]
    fn worker_rejects_direct_calls_even_from_launcher() {
        let fake = Fake::samsung();
        for caller in [None, Some(LAUNCHER), Some("org.other.system")] {
            assert_eq!(
                crate::worker::execute("io.github.tizenforge.system", caller, Request::UseLauncher, Some(LAUNCHER), &fake),
                Err("denied")
            );
        }
        // The owner always names the new Home app.
        let package = "io.github.tizenforge.system";
        assert_eq!(crate::worker::execute(package, Some(package), Request::UseLauncher, None, &fake), Err("invalid"));
        assert_eq!(fake.writes.get(), 0);
    }

    #[test]
    fn worker_check_reads_without_writing() {
        let fake = Fake::samsung();
        let package = "io.github.tizenforge.system";
        assert_eq!(crate::worker::execute(package, Some(package), Request::Home, None, &fake), Ok(HomeApp::SAMSUNG.into()));
        assert_eq!(fake.writes.get(), 0);
    }

    #[test]
    fn bad_requests_cannot_write() {
        let fake = Fake::samsung();
        let mut message = request(Request::UseLauncher);
        message.data.add("op", "home.set");
        assert_eq!(reply(&message, &fake), Some(Response::Error("unsupported".into())));
        message = request(Request::UseLauncher);
        message.data.add("id", "bad");
        assert_eq!(reply(&message, &fake), None);
        message = request(Request::UseLauncher);
        message.remote.port_name.clear();
        assert_eq!(reply(&message, &fake), None);
        assert_eq!(fake.writes.get(), 0);
    }

    #[test]
    fn switch_both_ways_and_skip_duplicate_writes() {
        let fake = Fake::samsung();
        let mut message = request(Request::UseLauncher);
        message.data.add("target", "org.other.app");
        for _ in 0..2 {
            assert_eq!(reply(&message, &fake), Some(Response::Home { application_id: LAUNCHER.into() }));
        }
        assert_eq!(fake.writes.get(), 1);
        assert_eq!(reply(&request(Request::UseSamsung), &fake), Some(Response::Home { application_id: HomeApp::SAMSUNG.into() }));
        assert_eq!(fake.read().unwrap(), state(HomeApp::SAMSUNG));
    }

    #[test]
    fn each_home_app_replaces_the_other() {
        let fake = Fake::samsung();
        for caller in [ANDROID, LAUNCHER, ANDROID] {
            let mut message = request(Request::UseLauncher);
            message.remote.application_id = caller.into();
            assert_eq!(reply(&message, &fake), Some(Response::Home { application_id: caller.into() }));
            assert_eq!(fake.read().unwrap(), state(caller));
        }
        assert_eq!(fake.writes.get(), 3);
    }

    #[test]
    fn require_snapshot_before_writing() {
        let fake = Fake::default();
        assert_eq!(change(&fake, LAUNCHER), Err("unavailable"));
        assert_eq!(fake.writes.get(), 0);
    }

    #[test]
    fn partial_change_rolls_back() {
        let fake = Fake { partial: true, ..Fake::samsung() };
        assert_eq!(change(&fake, LAUNCHER), Err("update_failed"));
        assert_eq!(fake.read().unwrap(), state(HomeApp::SAMSUNG));
    }

    #[test]
    fn verify_rollback_even_when_it_reports_success() {
        let fake = Fake { partial: true, broken_restore: true, ..Fake::samsung() };
        assert_eq!(change(&fake, LAUNCHER), Err("rollback_failed"));
    }
}
