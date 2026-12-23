//! Separate owner-context test package. Never switch Home in a smoke test.
mod drm;
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_packages::{ApplicationManager, HomeApp};
use tizenforge_system_client::{
    Apk, Home, Install, InstallRequest, MAX_TIME_SERVERS, Phase, Request, Response, SystemClient, SystemOption,
};

tizenforge_app::app_main!(main);

fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    if option_env!("TF_DRM_PROBE").is_some() {
        return drm::run();
    }
    let service = "org.tfprobe.system";
    let mut client = SystemClient::new(app, service)?;
    if option_env!("TF_INSTALL_PROBE").is_some() {
        return installation(app, &mut client);
    }
    let launcher = app.application_id() == "org.tfprobe.launcher";
    let requests = if launcher {
        [Request::Status, Request::UseLauncher, Request::UseSamsung, Request::Time, Request::Options, Request::Services]
    } else {
        [Request::Status, Request::Home, Request::UseLauncher, Request::Time, Request::Options, Request::Services]
    };
    for request in requests {
        let start = Instant::now();
        let id = match request {
            Request::Status => client.status()?,
            Request::Home => client.default_home()?,
            Request::UseLauncher => client.set_default_home(Home::Launcher)?,
            Request::UseSamsung => client.set_default_home(Home::Samsung)?,
            Request::UseApp => client.set_home_app(app.application_id())?,
            Request::Time => client.time_servers()?,
            Request::Options => client.options()?,
            Request::SetOption => return Err("options.set is not part of the check".into()),
            Request::Services => client.services()?,
            Request::SetService => return Err("services.set is not part of the check".into()),
            // A new list needs an answer of the user.
            Request::SetTime => return Err("time.set is not part of the check".into()),
            // The check opens no other app.
            Request::Close => return Err("app.close is not part of the check".into()),
        };
        loop {
            let remaining = Duration::from_secs(20).saturating_sub(start.elapsed());
            if app.stopped() || remaining.is_zero() {
                return Err("system did not reply".into());
            }
            let events = app.wait(remaining)?;
            let Some((_, response)) = events.iter().filter_map(|event| client.response(event)).find(|(n, _)| *n == id) else {
                continue;
            };
            match (request, response) {
                (Request::Status, Response::Status { version, can_change_home, .. }) if version == "simulated" && can_change_home => {}
                (Request::UseLauncher, Response::Home { application_id }) if application_id == app.application_id() => {}
                (Request::UseSamsung, Response::Home { application_id }) if launcher && application_id == HomeApp::SAMSUNG => {}
                (Request::Home, Response::Home { application_id }) if !application_id.is_empty() => {}
                (Request::Time, Response::Time { servers, .. }) if servers.len() <= MAX_TIME_SERVERS => {}
                (Request::Options, Response::Options(list)) if list.len() == SystemOption::ALL.len() => {}
                (Request::Services, Response::Services(_)) => {}
                (_, Response::Error(code)) => {
                    return Err(format!("{request:?} failed with {code}").into());
                }
                _ => return Err(format!("unexpected response to {request:?}").into()),
            }
            log::info!("probe: {request:?} passed in {:?}", start.elapsed());
            break;
        }
    }
    Ok(())
}

fn wait<T>(
    app: &Application,
    id: u64,
    reply: impl Fn(&Event) -> Option<(u64, Result<T, String>)>,
) -> Result<T, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(36);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if app.stopped() || remaining.is_zero() {
            return Err("reply timeout".into());
        }
        let events = app.wait(remaining)?;
        if let Some((_, result)) = events.iter().filter_map(&reply).find(|(n, _)| *n == id) {
            return Ok(result?);
        }
    }
}

/// The check script puts `test.apk` and its hash in the data folder. The probe installs and removes the app.
fn installation(app: &Application, client: &mut SystemClient) -> Result<(), Box<dyn std::error::Error>> {
    let data = app.directory_info().data;
    let install = |path: &std::path::Path, sha256: &str| InstallRequest::Install {
        files: vec![Apk { path: path.to_string_lossy().into(), sha256: sha256.into() }],
        icon: None,
    };
    let file = data.join("test.apk");
    let sha256 = std::fs::read_to_string(data.join("test.sha256"))?;
    let apk = install(&file, sha256.trim());
    let wrong = install(&file, &"0".repeat(64));
    let outside = install("/etc/passwd".as_ref(), &"0".repeat(64));
    for (request, error) in [(wrong, "changed"), (outside, "denied")] {
        let state = finish(app, client, &request)?;
        if state.phase != Phase::Failed || state.error != error {
            return Err(format!("expected {error}, not {state:?}").into());
        }
        log::info!("probe: {error} passed");
    }
    let id = client.install(&apk)?;
    let job = wait(app, id, |e| client.install_response(e))?.job;
    let id = client.install(&InstallRequest::Cancel { job })?;
    wait(app, id, |e| client.install_response(e))?;
    let state = finish(app, client, &InstallRequest::Status)?;
    if state.error != "cancelled" {
        return Err(format!("the cancel gave {state:?}").into());
    }
    log::info!("probe: cancel passed");
    // The check script gives this answer instead of the user.
    let answer = |yes: bool| std::fs::write(data.join("test.answer"), yes.to_string());
    answer(false)?;
    let state = finish(app, client, &apk)?;
    if state.error != "cancelled" {
        return Err(format!("the refusal gave {state:?}").into());
    }
    log::info!("probe: refusal passed");
    answer(true)?;
    let start = Instant::now();
    let state = finish(app, client, &apk)?;
    log::info!("probe: {state:?} in {:?}", start.elapsed());
    if state.phase != Phase::Done {
        return Err("the installation failed".into());
    }
    let again = finish(app, client, &apk)?;
    log::info!("probe: reinstall gave {:?} {}", again.phase, again.detail);
    let package = state.package;
    for visible in [false, true] {
        let package = package.clone();
        let request = if visible { InstallRequest::Enable { package } } else { InstallRequest::Disable { package } };
        let state = match finish(app, client, &request) {
            Err(e) if e.to_string() == "no-root" => {
                log::info!("probe: no disable and enable without the root helpers");
                break;
            }
            state => state?,
        };
        let found = ApplicationManager::installed_application(&state.package)?.is_some();
        log::info!("probe: {state:?}, visible {found}");
        if state.phase != Phase::Done || found != visible {
            return Err("the change failed".into());
        }
    }
    let removed = finish(app, client, &InstallRequest::Remove { package })?;
    if again.phase != Phase::Done || removed.phase != Phase::Done {
        return Err(format!("{again:?} {removed:?}").into());
    }
    log::info!("probe: installation passed");
    Ok(())
}

fn finish(app: &Application, client: &mut SystemClient, request: &InstallRequest) -> Result<Install, Box<dyn std::error::Error>> {
    let id = client.install(request)?;
    let mut state = wait(app, id, |e| client.install_response(e))?;
    let mut last = state.phase;
    let deadline = Instant::now() + Duration::from_secs(300);
    while !state.phase.is_final() {
        if app.stopped() || Instant::now() > deadline {
            return Err(format!("no end of {state:?}").into());
        }
        app.wait(Duration::from_millis(100))?;
        let id = client.install(&InstallRequest::Status)?;
        state = wait(app, id, |e| client.install_response(e))?;
        if state.phase != last {
            log::info!("probe: {:?}", state.phase);
            last = state.phase;
        }
    }
    Ok(state)
}
