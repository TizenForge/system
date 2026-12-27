//! The DRM service of the Android apps. The content decryption modules of the TV need the rights of a system process, so
//! this service calls them. The server is in `tizenforge-system-drm-server`.
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_drm_server::{Clients, Server, accepted_sessions, open_sessions};
use tizenforge_system_install::Places;

/// A client starts the service again, so it need not wait for the next one.
const IDLE: Duration = Duration::from_secs(10 * 60);

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let system = crate::system(app);
    let prefix = system.strip_suffix(".system").ok_or("expected <prefix>.system")?;
    let clients = Clients::new(prefix, Places::tv(system).apps);
    loop {
        let server = Server::start(prefix, clients.clone())?;
        if !wait_until_idle(app)? {
            return Ok(());
        }
        if server.stop()? {
            log::info!("system-drm: no client for {IDLE:?}");
            return Ok(());
        }
    }
}

/// Gives false when the TV ends the service.
fn wait_until_idle(app: &Application) -> tizenforge_app::Result<bool> {
    let mut last = (accepted_sessions(), Instant::now());
    while last.1.elapsed() < IDLE {
        let events = app.wait(Duration::from_secs(60))?;
        if app.stopped() || events.iter().any(|event| matches!(event, Event::Terminate)) {
            return Ok(false);
        }
        let accepted = accepted_sessions();
        if open_sessions() > 0 || accepted != last.0 {
            last = (accepted, Instant::now());
        }
    }
    Ok(true)
}
