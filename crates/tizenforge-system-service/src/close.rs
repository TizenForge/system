//! Ends an app that ignores the request of the launcher. This service has no right for the signal, so the reaper sends it.
use tizenforge_app::Application;
use tizenforge_packages::{AppState, ApplicationComponentType, ApplicationInfo, ApplicationManager};
use tizenforge_system_protocol::encode_close;

/// Only an app that shows the running apps to the user can end one.
fn allowed(caller: &str, launcher: &str, home: Option<&str>) -> bool {
    caller == launcher || Some(caller) == home
}

/// True for an app that the user can see and open again. The Home app stays.
fn closable(app: &ApplicationInfo, caller: &str, home: Option<&str>) -> bool {
    app.component_type == Some(ApplicationComponentType::Ui)
        && !app.is_no_display
        && app.application_id != caller
        && Some(app.application_id.as_str()) != home
}

pub fn request(app: &Application, caller: &str, launcher: &str, home: Option<&str>, target: &str, pid: u32) -> Result<(), &'static str> {
    if !allowed(caller, launcher, home) {
        return Err("denied");
    }
    let unavailable = |e| {
        log::warn!("system: close {target}: {e}");
        "unavailable"
    };
    if !ApplicationManager::installed_application(target).map_err(unavailable)?.is_some_and(|info| closable(&info, caller, home)) {
        return Err("invalid");
    }
    let running = ApplicationManager::running_application(target).map_err(unavailable)?;
    if !running.is_some_and(|c| c.process_id == pid && matches!(c.state, AppState::Foreground | AppState::Background)) {
        return Err("not-running");
    }
    if !crate::jobs::has_root(app) {
        return Err("no-root");
    }
    log::info!("system: {caller} closes {target} as {pid}");
    crate::jobs::start(app, "reap", encode_close(0, target, pid)).map(|_| ()).map_err(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCHER: &str = "io.tf.launcher";
    const HOME: &str = "org.example.home";

    #[test]
    fn only_the_launcher_and_the_home_app_close_apps() {
        assert!(allowed(LAUNCHER, LAUNCHER, None));
        assert!(allowed(HOME, LAUNCHER, Some(HOME)));
        assert!(!allowed("org.example.app", LAUNCHER, Some(HOME)));
        assert!(!allowed("", LAUNCHER, None));
    }

    #[test]
    fn services_hidden_apps_and_the_home_app_stay() {
        let app = |id: &str, component_type, is_no_display| ApplicationInfo {
            application_id: id.into(),
            package_id: id.into(),
            label: String::new(),
            icon_path: Default::default(),
            executable_path: Default::default(),
            application_type: "webapp".into(),
            component_type: Some(component_type),
            is_no_display,
            is_on_boot: false,
            is_preload: true,
            metadata: Default::default(),
        };
        use ApplicationComponentType::{Service, Ui};
        assert!(closable(&app("com.samsung.tv.store", Ui, false), LAUNCHER, Some(HOME)));
        assert!(!closable(&app("com.samsung.tv.store", Service, false), LAUNCHER, Some(HOME)));
        assert!(!closable(&app("com.samsung.tv.store", Ui, true), LAUNCHER, Some(HOME)));
        assert!(!closable(&app(HOME, Ui, false), LAUNCHER, Some(HOME)));
        assert!(!closable(&app(LAUNCHER, Ui, false), LAUNCHER, Some(HOME)));
    }
}
