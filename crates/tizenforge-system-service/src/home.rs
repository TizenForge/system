//! Tests of the way from a Home request to its worker.
use crate::owner::{Action, dispatch};
use std::time::Duration;
use tizenforge_app::{
    Bundle,
    messages::{Message, RemotePort},
};
use tizenforge_packages::HomeApp;
use tizenforge_system_home::*;
use tizenforge_system_protocol::{self as protocol, Request, Response};

const LAUNCHER: &str = "io.github.tizenforge.launcher";
const ANDROID: &str = "com.spocky.projengmenu";
use tizenforge_system_home::simulation::{Fake, state};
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
        || true,
    )?;
    // The user accepts.
    if let Action::Ask(id, crate::ask::Question::Home(target)) = action {
        action = Action::Worker(id, Request::UseLauncher, target);
    }
    let data = match action {
        Action::Reply(data) => data,
        Action::Worker(id, op, target) => protocol::encode(
            id,
            match worker::execute(
                "io.github.tizenforge.system",
                Some("io.github.tizenforge.system"),
                op,
                Some(target.as_str()).filter(|target| !target.is_empty()),
                || current(fake),
                |target| change(fake, target).map_err(Into::into),
            ) {
                Ok(application_id) => Response::Home { application_id },
                Err(code) => Response::Error(code),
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
            worker::execute(
                "io.github.tizenforge.system",
                caller,
                Request::UseLauncher,
                Some(LAUNCHER),
                || current(&fake),
                |target| change(&fake, target).map_err(Into::into)
            ),
            Err("denied".into())
        );
    }
    // The owner always names the new Home app.
    let package = "io.github.tizenforge.system";
    assert_eq!(
        worker::execute(
            package,
            Some(package),
            Request::UseLauncher,
            None,
            || current(&fake),
            |target| change(&fake, target).map_err(Into::into)
        ),
        Err("invalid".into())
    );
    assert_eq!(fake.writes.get(), 0);
}

#[test]
fn worker_check_reads_without_writing() {
    let fake = Fake::samsung();
    let package = "io.github.tizenforge.system";
    assert_eq!(
        worker::execute(package, Some(package), Request::Home, None, || current(&fake), |target| change(&fake, target).map_err(Into::into)),
        Ok(HomeApp::SAMSUNG.into())
    );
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
