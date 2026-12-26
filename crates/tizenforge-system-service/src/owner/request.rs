//! The meaning of each request of an app.
use crate::ask::Question;
use crate::{options, watch};
use std::path::Path;
use std::time::Duration;
use tizenforge_app::Bundle;
use tizenforge_app::messages::{Message, RemotePort};
use tizenforge_packages::{ApplicationManager, HomeApp};
use tizenforge_system_core::clock;
use tizenforge_system_core::startup::Startup;
use tizenforge_system_protocol::{
    PORT, Request, Response, decode_close, decode_request, decode_servers, decode_set_option, decode_set_service, decode_use_app, encode,
};

pub(super) fn error(id: u64, code: &str) -> Bundle {
    encode(id, Response::Error(code.into()))
}

/// Each app can send requests. A sender without a port cannot receive the answer.
pub(super) fn is_client(message: &Message) -> bool {
    let caller = &message.remote;
    message.port_name == PORT && !caller.port_name.is_empty() && !caller.application_id.is_empty()
}

pub enum Action {
    Reply(Bundle),
    /// The text is the app that `UseLauncher` selects.
    Worker(u64, Request, String),
    Ask(u64, Question),
    /// The list is the saved one, so the user need not confirm it.
    SetTime(u64, Vec<String>),
    /// An app and its process ID.
    Close(u64, String, u32),
    Services(u64),
    /// The app ID of a service, and if it starts.
    SetService(u64, String, bool),
}

/// A service or a widget shows no Home screen. An error of the query is no proof, and the TV checks the app again.
pub(super) fn can_be_home(id: &str) -> bool {
    use tizenforge_packages::ApplicationComponentType as Type;
    match ApplicationManager::installed_application(id) {
        Ok(Some(app)) => !matches!(app.component_type, Some(Type::Service | Type::Widget | Type::Watch)),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// An app can select only itself.
pub(super) fn target_of(op: Request, caller: &RemotePort) -> String {
    match op {
        Request::UseLauncher => caller.application_id.clone(),
        _ => String::new(),
    }
}

pub(super) fn status(uptime: Duration, dir: &Path, startup: &Startup, can_change_home: bool) -> Response {
    Response::Status {
        version: if option_env!("TF_SYSTEM_CHECK").is_some() { "simulated".into() } else { env!("CARGO_PKG_VERSION").into() },
        uptime_seconds: uptime.as_secs(),
        can_change_home,
        // tizenforge can also change Home, and it does not clear the notice.
        home_fallback: watch::fell_back(dir) && startup.current().is_ok_and(|home| home == HomeApp::SAMSUNG),
    }
}

pub fn dispatch(message: &Message, uptime: Duration, dir: &Path, startup: &Startup, can_change_home: impl Fn() -> bool) -> Option<Action> {
    let caller = &message.remote;
    if !is_client(message) {
        return None;
    }
    let (id, request) = decode_request(&message.data)?;
    let response = match request {
        Some(Request::Status) => status(uptime, dir, startup, can_change_home()),
        // The smoke package exercises the entire worker path without changing Home.
        Some(Request::Home) if option_env!("TF_SYSTEM_CHECK").is_some() => {
            return Some(Action::Worker(id, Request::Home, String::new()));
        }
        Some(Request::Home) => match startup.current() {
            Ok(application_id) => Response::Home { application_id },
            Err(_) => Response::Error("unavailable".into()),
        },
        Some(op @ (Request::UseLauncher | Request::UseSamsung)) => {
            let target = target_of(op, caller);
            // The smoke test asks from a service.
            let check = option_env!("TF_SYSTEM_CHECK").is_some();
            if op == Request::UseLauncher && !check && !can_be_home(&target) {
                return Some(Action::Reply(error(id, "invalid")));
            }
            // Samsung Home is always a safe way back, and the present Home app changes nothing.
            let same = startup.current().is_ok_and(|home| home == target);
            if op == Request::UseLauncher && !same && !can_change_home() {
                return Some(Action::Reply(error(id, "no-root")));
            }
            if op == Request::UseLauncher && !same {
                return Some(Action::Ask(id, Question::Home(target)));
            }
            return Some(Action::Worker(id, op, target));
        }
        Some(Request::UseApp) if ![&startup.launcher, &startup.settings].contains(&&caller.application_id) => {
            Response::Error("denied".into())
        }
        Some(Request::UseApp) => match decode_use_app(&message.data) {
            Some(HomeApp::SAMSUNG) => return Some(Action::Worker(id, Request::UseSamsung, String::new())),
            Some(target) if startup.current().is_ok_and(|home| home == target) => Response::Home { application_id: target.into() },
            Some(target) if target != startup.id && can_be_home(target) && !can_change_home() => Response::Error("no-root".into()),
            Some(target) if target != startup.id && can_be_home(target) && caller.application_id == startup.settings => {
                return Some(Action::Worker(id, Request::UseLauncher, target.into()));
            }
            Some(target) if target != startup.id && can_be_home(target) => {
                return Some(Action::Ask(id, Question::Home(target.into())));
            }
            _ => Response::Error("invalid".into()),
        },
        Some(Request::Time) => Response::Time { servers: clock::servers(dir), last: clock::last(dir) },
        // The clock of the whole TV depends on the list, and the user chooses it in the TizenForge app.
        Some(Request::SetTime) if caller.application_id != startup.settings => Response::Error("denied".into()),
        Some(Request::SetTime) => {
            let Some(servers) = decode_servers(&message.data) else {
                return Some(Action::Reply(error(id, "invalid")));
            };
            return Some(Action::SetTime(id, servers));
        }
        Some(Request::Options) => Response::Options(options::all(dir)),
        Some(Request::SetOption) => match decode_set_option(&message.data) {
            Some((option, on)) if options::is_on(dir, option) != on => return Some(Action::Ask(id, Question::Option(option, on))),
            Some(_) => Response::Options(options::all(dir)),
            None => Response::Error("invalid".into()),
        },
        Some(Request::Services) => return Some(Action::Services(id)),
        Some(Request::SetService) => match decode_set_service(&message.data) {
            Some((service, on)) => return Some(Action::SetService(id, service, on)),
            None => Response::Error("invalid".into()),
        },
        Some(Request::Close) => match decode_close(&message.data) {
            Some((target, pid)) => return Some(Action::Close(id, target, pid)),
            None => Response::Error("invalid".into()),
        },
        None => Response::Error("unsupported".into()),
    };
    Some(Action::Reply(encode(id, response)))
}

#[cfg(test)]
mod tests {
    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tf-service-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    use super::super::change::verified;
    use super::*;
    use crate::ask;
    use std::fs;
    use tizenforge_system_protocol::REPLIES;
    use tizenforge_system_protocol::decode;

    const LAUNCHER: &str = "io.github.tizenforge.launcher";
    const HOME: &str = "com.spocky.projengmenu";

    fn request(op: &str, extra: &[(&str, &str)], caller: &str) -> Message {
        let mut data = Bundle::default();
        data.add("id", "5");
        data.add("op", op);
        for (key, value) in extra {
            data.add(*key, *value);
        }
        Message { port_name: PORT.into(), remote: RemotePort::new(caller, REPLIES, false), data }
    }

    #[test]
    fn the_removed_operations_are_unsupported() {
        let dir = folder("removed");
        for op in ["state.get", "state.set", "state.list", "backup.list", "backup.restore"] {
            let Some(Action::Reply(reply)) = dispatch(
                &request(op, &[("key", "home")], HOME),
                Duration::ZERO,
                &dir,
                &Startup::new("io.github.tizenforge.system", &dir),
                || true,
            ) else {
                panic!("{op} gives a reply");
            };
            assert_eq!(reply.get("error"), Some("unsupported"));
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_worker_must_report_the_selected_app() {
        let home = |id: &str| Response::Home { application_id: id.into() };
        assert_eq!(verified("", Request::Home, home(LAUNCHER)), home(LAUNCHER));
        assert_eq!(verified(HOME, Request::UseLauncher, home(HOME)), home(HOME));
        assert!(matches!(verified(HOME, Request::UseLauncher, home(LAUNCHER)), Response::Error(_)));
        assert_eq!(verified("", Request::UseSamsung, home(HomeApp::SAMSUNG)), home(HomeApp::SAMSUNG));
        assert!(matches!(verified("", Request::UseSamsung, home(HOME)), Response::Error(_)));
        let failed = Response::Error("rollback_failed".into());
        assert_eq!(verified(HOME, Request::UseLauncher, failed.clone()), failed);
    }

    #[test]
    fn each_app_can_select_itself_as_home() {
        let dir = folder("home-right");
        let ask = |op, extra: &[(&str, &str)], caller| {
            let message = request(op, extra, caller);
            dispatch(&message, Duration::ZERO, &dir, &Startup::new("io.github.tizenforge.system", &dir), || true)
        };
        for caller in [LAUNCHER, HOME] {
            // A client cannot name the target.
            let action = ask("home.launcher", &[("target", "org.example.other")], caller);
            assert!(matches!(action, Some(Action::Ask(5, Question::Home(target))) if target == caller));
            let action = ask("home.samsung", &[], caller);
            assert!(matches!(action, Some(Action::Worker(5, Request::UseSamsung, target)) if target.is_empty()));
            let Some(Action::Reply(reply)) = ask("status", &[], caller) else {
                panic!("status gives a reply");
            };
            assert_eq!(reply.get("can_change_home"), Some("true"));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn without_root_only_samsung_home_can_be_selected() {
        let dir = folder("home-no-root");
        let ask = |op, extra: &[(&str, &str)], caller| {
            let startup = Startup::new("io.github.tizenforge.system", &dir);
            dispatch(&request(op, extra, caller), Duration::ZERO, &dir, &startup, || false)
        };
        for (op, extra, caller) in [
            ("home.launcher", &[][..], LAUNCHER),
            ("home.app", &[("app", HOME)][..], LAUNCHER),
            ("home.app", &[("app", HOME)][..], "io.github.tizenforge.system.settings"),
        ] {
            let Some(Action::Reply(reply)) = ask(op, extra, caller) else {
                panic!("{op} from {caller} gives a reply");
            };
            assert_eq!(reply.get("error"), Some("no-root"));
        }
        assert!(matches!(ask("home.samsung", &[], LAUNCHER), Some(Action::Worker(5, Request::UseSamsung, _))));
        let Some(Action::Reply(reply)) = ask("status", &[], LAUNCHER) else {
            panic!("status gives a reply");
        };
        assert_eq!(reply.get("can_change_home"), Some("false"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_launcher_and_the_own_app_can_name_the_home_app() {
        let dir = folder("home-app");
        let ask = |app: &str, caller| {
            let startup = Startup::new("io.github.tizenforge.system", &dir);
            dispatch(&request("home.app", &[("app", app)], caller), Duration::ZERO, &dir, &startup, || true)
        };
        let code = |action| match action {
            Some(Action::Reply(reply)) => reply.get("error").map(String::from),
            _ => None,
        };
        let action = ask("org.example.player", LAUNCHER);
        assert!(matches!(action, Some(Action::Ask(5, Question::Home(target))) if target == "org.example.player"));
        let action = ask(HomeApp::SAMSUNG, LAUNCHER);
        assert!(matches!(action, Some(Action::Worker(5, Request::UseSamsung, target)) if target.is_empty()));
        let action = ask("org.example.player", "io.github.tizenforge.system.settings");
        assert!(matches!(action, Some(Action::Worker(5, Request::UseLauncher, target)) if target == "org.example.player"));
        assert_eq!(code(ask("org.example.player", HOME)).as_deref(), Some("denied"));
        assert_eq!(code(ask(HOME, HOME)).as_deref(), Some("denied"));
        for wrong in ["", "../app", "io.github.tizenforge.system.startup"] {
            assert_eq!(code(ask(wrong, LAUNCHER)).as_deref(), Some("invalid"), "{wrong}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_app_can_read_the_time_servers_and_the_settings_change_them() {
        let dir = folder("time");
        let ask = |extra: &[(&str, &str)], caller| {
            let op = if extra.is_empty() { "time.get" } else { "time.set" };
            dispatch(&request(op, extra, caller), Duration::ZERO, &dir, &Startup::new("io.github.tizenforge.system", &dir), || true)
        };
        const SETTINGS: &str = "io.github.tizenforge.system.settings";
        let code = |action| match action {
            Some(Action::Reply(reply)) => reply.get("error").map(String::from),
            _ => None,
        };
        for caller in [LAUNCHER, HOME, SETTINGS] {
            let Some(Action::Reply(reply)) = ask(&[], caller) else {
                panic!("time.get gives a reply");
            };
            assert_eq!(decode(&reply), Some((5, Response::Time { servers: vec!["pool.ntp.org".into()], last: None })));
        }
        for caller in [LAUNCHER, HOME] {
            assert_eq!(code(ask(&[("servers", "192.0.2.1")], caller)).as_deref(), Some("denied"));
        }
        let action = ask(&[("servers", "192.0.2.1\ntime.example.com")], SETTINGS);
        assert!(matches!(action, Some(Action::SetTime(5, servers)) if servers == ["192.0.2.1", "time.example.com"]));
        for wrong in ["192.0.2.1:123", "a\nb\nc\nd\ne", "ntp://example.com"] {
            assert_eq!(code(ask(&[("servers", wrong)], SETTINGS)).as_deref(), Some("invalid"), "{wrong}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_restart_ends_an_open_question_but_no_installation() {
        use tizenforge_system_install::Record;
        use tizenforge_system_protocol::{Action, Phase};
        let dir = folder("open-question");
        for (action, phase) in [(Action::Home, Phase::Failed), (Action::Remove, Phase::Confirming)] {
            let mut record = Record::create(&dir, 3).unwrap();
            record.describe(|state| state.action = action);
            record.phase(Phase::Confirming);
            ask::clear(&dir);
            assert_eq!(Record::read(&dir).phase, phase);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
