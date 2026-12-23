//! A short-lived Home worker. The public port and the events stay with the owner service while a change runs.
use crate::{Settings, Tv, current, simulation};
use std::time::{Duration, Instant};
use tizenforge_app::{AppControl, AppControlReplyResult, Application, Event, LaunchId};
use tizenforge_packages::HomeApp;
use tizenforge_system_protocol::{Request, Response, decode_request, encode, encode_request};

/// Starts the `worker`. Requires appmanager.launch on the owner service.
pub fn launch(app: &Application, worker: &str, id: u64, op: Request, target: &str) -> tizenforge_app::Result<LaunchId> {
    let mut control = AppControl::new(worker);
    control.extra_data = encode_request(id, op);
    if !target.is_empty() {
        control.extra_data.add(TARGET, target);
    }
    control.send_launch_request_for_reply(app)
}

const TARGET: &str = "target";

/// The owner names the new Home app in `target`. The TV refuses an app that is not installed.
pub fn execute(
    package: &str,
    caller: Option<&str>,
    request: Request,
    target: Option<&str>,
    read: impl FnOnce() -> Result<String, String>,
    change: impl FnOnce(&str) -> Result<(), String>,
) -> Result<String, String> {
    if caller != Some(package) {
        return Err("denied".into());
    }
    let target = match request {
        Request::Home => {
            return read().map_err(|_| "unavailable".into());
        }
        Request::UseLauncher => target.ok_or("invalid")?.to_string(),
        Request::UseSamsung => HomeApp::SAMSUNG.into(),
        Request::Status
        | Request::UseApp
        | Request::Time
        | Request::Options
        | Request::SetOption
        | Request::Services
        | Request::SetService
        | Request::SetTime
        | Request::Close => {
            return Err("unsupported".into());
        }
    };
    change(&target)?;
    Ok(target)
}

/// Runs one request of the owner service in `package` and replies. `simulate` is only for the smoke test.
pub fn run(
    app: &Application,
    package: &str,
    simulate: bool,
    change: impl Fn(&str) -> Result<(), String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.stopped() && Instant::now() < deadline {
        for event in app.wait(deadline.saturating_duration_since(Instant::now()))? {
            let Event::AppControl(control) = event else {
                continue;
            };
            let Some((id, op)) = decode_request(&control.extra_data) else {
                continue;
            };
            let Some(op) = op else { continue };
            // The test service reads the real snapshot but never mutates TV settings.
            // Start the simulation at the opposite Home so both writes do work.
            let caller = control.caller_application_id();
            let target = control.extra_data.get(TARGET);
            let result = if simulate && op != Request::Home {
                let fake = simulation::Fake::samsung();
                if op == Request::UseSamsung {
                    fake.set("org.tfprobe.launcher")?;
                }
                execute(package, caller, op, target, || current(&fake), |target| crate::change(&fake, target).map_err(Into::into))
            } else {
                execute(package, caller, op, target, || current(&Tv), &change)
            };
            let response = match result {
                Ok(application_id) => Response::Home { application_id },
                Err(code) => Response::Error(code),
            };
            let reply = AppControl { extra_data: encode(id, response), ..Default::default() };
            control.reply_to_launch_request(&reply, AppControlReplyResult::Succeeded)?;
            return Ok(());
        }
    }
    Ok(())
}
