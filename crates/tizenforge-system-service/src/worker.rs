//! Short-lived Home worker in the SDK context. The public port stays with the owner.
use crate::home::{self, Settings};
use std::time::{Duration, Instant};
use tizenforge_app::{AppControl, AppControlReplyResult, Application, Event, LaunchId};
use tizenforge_packages::HomeApp;
use tizenforge_system_protocol::{Request, Response, decode_request, encode, encode_request};

/// Requires appmanager.launch on the owner service.
pub fn launch(app: &Application, id: u64, op: Request, target: &str) -> tizenforge_app::Result<LaunchId> {
    let mut control = AppControl::new(format!("{}.home", app.package_id()));
    control.extra_data = encode_request(id, op);
    if !target.is_empty() {
        control.extra_data.add(TARGET, target);
    }
    control.send_launch_request_for_reply(app)
}

const TARGET: &str = "target";

/// The owner names the new Home app in `target`. The TV refuses an app that is not installed.
pub(crate) fn execute(
    package: &str,
    caller: Option<&str>,
    request: Request,
    target: Option<&str>,
    settings: &impl Settings,
) -> Result<String, &'static str> {
    if caller != Some(package) {
        return Err("denied");
    }
    let target = match request {
        Request::Home => {
            return settings.read().map(|state| state.operation).map_err(|_| "unavailable");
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
            return Err("unsupported");
        }
    };
    home::change(settings, &target)?;
    Ok(target)
}

/// Requires the SDK context to write Home settings.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 901 {
        return Err("Home worker requires the SDK context".into());
    }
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
            let package = app.package_id();
            let caller = control.caller_application_id();
            let target = control.extra_data.get(TARGET);
            let result = if option_env!("TF_SYSTEM_CHECK").is_some() && op != Request::Home {
                let fake = home::simulation::Fake::samsung();
                if op == Request::UseSamsung {
                    fake.set("org.tfprobe.launcher")?;
                }
                execute(package, caller, op, target, &fake)
            } else {
                execute(package, caller, op, target, &home::Tv)
            };
            let response = match result {
                Ok(application_id) => Response::Home { application_id },
                Err(code) => Response::Error(code.into()),
            };
            let reply = AppControl { extra_data: encode(id, response), ..Default::default() };
            control.reply_to_launch_request(&reply, AppControlReplyResult::Succeeded)?;
            return Ok(());
        }
    }
    Ok(())
}
