//! The TV opens this app as its Home app. At the first start after power on it shows the splash, sets the clock and
//! starts the services. Then, and at each press of the Home key, it opens the Home app that the user chose.
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tizenforge_app::{AppControl, AppControlResult, Application, Event, LaunchId};
use tizenforge_packages::{ApplicationInfo, ApplicationManager, HomeApp};
use tizenforge_system_boot as shared;
use tizenforge_window::Window;

mod clock;
mod splash;

/// This file exists while the boot work runs. When a boot finds it, the boot work crashed at the boot before, or the TV
/// lost its power. That boot skips the work.
const BOOT_UNFINISHED: &str = "boot-unfinished";
/// The seconds after power on in which a first start belongs to the boot. The TV opens Startup after about 8 to 10 seconds.
const BOOT_TIME: f64 = 60.0;
/// A failed launch of the Home app does not select Samsung Home when a launch of the same app passed in this time.
const RECENT_LAUNCH: Duration = Duration::from_secs(10);
/// After this number of starts without an open Home app in one power cycle, the app opens Samsung Home.
const FAILED_STARTS: u32 = 2;

/// The Home app opens after this time when the TV does not report that the splash is visible.
const SPLASH: Duration = Duration::from_secs(2);
/// The splash goes after this time when the Home app does not cover it. The first start of the Launcher after an
/// installation took 7 seconds on the S90C, and live TV shows behind the splash.
const HAND_OVER: Duration = Duration::from_secs(15);
/// The TV adds this key to a launch of the Home app with the Home key. Samsung Home opens in another way without it.
const ENTRY_POINT: &str = "entry_point";
/// The wait of the event loop while the boot work runs.
const STEP: Duration = Duration::from_millis(20);
/// The root service writes this marker before it starts, when the boot reconcile pass is needed.
const RECONCILE_EXPECTED: &str = "/run/tizenforge-reconcile.expected";
/// The root service writes this marker after the read-only bind reconcile pass.
const RECONCILE_DONE: &str = "/run/tizenforge-reconcile.done";
/// The longest wait for the boot reconcile pass before the on-boot services start.
const RECONCILE_WAIT: Duration = Duration::from_secs(12);

tizenforge_app::app_main!(main);

/// The runtime folder of the user. A reboot empties it, and a restart of the app does not.
fn runtime_folder() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).or_else(|| {
        let uid = std::fs::metadata("/proc/self").ok()?.uid();
        Some(format!("/run/user/{uid}").into())
    });
    if folder.is_none() {
        log::warn!("startup: no runtime folder");
    }
    folder
}

/// Gives true only at the first start after power on.
fn first_start(runtime: Option<&Path>, id: &str) -> bool {
    let Some(folder) = runtime else { return true };
    match std::fs::File::create_new(folder.join(format!("{id}.started"))) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => {
            log::warn!("startup: cannot write the start marker in {}: {e}", folder.display());
            true
        }
    }
}

/// Counts this start and gives the number of earlier starts in this power cycle that did not open the Home app.
fn count_start(attempts: &Path) -> u32 {
    let earlier = std::fs::read_to_string(attempts).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0u32);
    if let Err(e) = std::fs::write(attempts, (earlier + 1).to_string()) {
        log::warn!("startup: cannot count the start in {}: {e}", attempts.display());
    }
    earlier
}

fn uptime() -> f64 {
    let text = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
    text.split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(f64::MAX)
}

/// Gives false after a boot that did not finish the boot work. The TV can also open Startup for the first time at a power
/// off after setup. That start leaves no marker, because the power off is not a crash of the boot work.
fn boot_work_allowed(unfinished: &Path, uptime: f64) -> bool {
    if uptime >= BOOT_TIME {
        return true;
    }
    if std::fs::remove_file(unfinished).is_ok() {
        log::warn!("startup: the boot work did not finish at the last boot, so this boot does not do it");
        return false;
    }
    if let Err(e) = std::fs::write(unfinished, "") {
        log::warn!("startup: cannot write {}: {e}", unfinished.display());
    }
    true
}

/// Without root, Startup can be the app of the boot while the Home key still opens Samsung Home. Both then open Samsung Home.
fn home_to_open(home_key: Option<String>, chosen: String) -> String {
    home_key.filter(|home| home == HomeApp::SAMSUNG).unwrap_or(chosen)
}

fn main(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let dir = app.directory_info().data;
    let package = app.package_id().to_string();
    let id = app.application_id().to_string();
    let keys = format!("{package}.root.keys");
    let default = shared::default_home(&package);
    let runtime = runtime_folder();
    let attempts = runtime.as_ref().map(|folder| folder.join(format!("{id}.attempts")));
    let failed = attempts.as_deref().map_or(0, count_start);
    let mut safe = failed >= FAILED_STARTS;
    if safe {
        log::warn!("startup: {failed} starts did not open the Home app, so this start opens Samsung Home");
    }
    let unfinished = dir.join(BOOT_UNFINISHED);
    let boot = first_start(runtime.as_deref(), &id) && !safe;
    let boot = boot && boot_work_allowed(&unfinished, uptime());
    let window = boot.then(|| Window::new(app).inspect_err(|e| log::warn!("startup: no splash: {e}")).ok()).flatten();
    let splash =
        window.as_ref().and_then(|window| splash::Splash::show(window).inspect_err(|e| log::warn!("startup: no splash: {e}")).ok());
    if boot {
        clock::set_early(&dir);
    }
    // At boot: the time of the splash, and the Home app to open after the first request to open it.
    let mut boot = boot.then(|| (Instant::now(), None::<String>));
    let mut visible = false;
    // The time when the Home app opened while the splash shows.
    let mut covered: Option<Instant> = None;
    let mut launches = Launches { app, pending: HashMap::new(), passed: HashMap::new(), attempts };
    // The app stays in memory, because a new process adds about 400 ms to each press of the Home key.
    'events: while !app.stopped() {
        let busy = boot.is_some() || covered.is_some();
        for event in app.wait(if busy { STEP } else { Duration::from_secs(60) })? {
            match event {
                Event::AppControl(request) => {
                    // The next press tries the chosen app again.
                    let home = if std::mem::take(&mut safe) {
                        HomeApp::SAMSUNG.to_string()
                    } else {
                        home_to_open(HomeApp::current().ok(), shared::home(&dir).unwrap_or_else(|| default.clone()))
                    };
                    match &mut boot {
                        Some((_, pending)) => {
                            if pending.is_none() {
                                if wait_for_reconcile(Path::new(RECONCILE_EXPECTED), Path::new(RECONCILE_DONE), RECONCILE_WAIT) {
                                    log::info!("startup: root reconcile finished at {:.1} s", uptime());
                                }
                                start_services(&mut launches, &shared::services_off(&dir));
                            }
                            *pending = Some(home);
                        }
                        None => {
                            launches.open_home(&home, request.extra_data.get(ENTRY_POINT));
                            restart(&mut launches, &package);
                            restart(&mut launches, &keys);
                        }
                    }
                }
                Event::Visible => {
                    visible = true;
                    log::info!("startup: splash at {:.2} s", uptime());
                }
                // The Home key service of System can open the Home app before this app does.
                Event::Pause => {
                    if let Some(splash) = &splash
                        && (covered.take().is_some() || boot.is_some())
                        && splash.remove()
                    {
                        log::info!("startup: the Home app covered the splash at {:.2} s", uptime());
                    }
                }
                Event::LaunchResult { request, result } => launches.finish(request, result),
                Event::Terminate => break 'events,
                _ => {}
            }
        }
        if let Some(window) = &window {
            window.events();
        }
        if let Some((shown, Some(_))) = &boot
            && (splash.is_none() || visible || shown.elapsed() >= SPLASH)
            && let Some((_, Some(home))) = boot.take()
        {
            launches.open_home(&home, None);
            covered = splash.as_ref().is_some_and(|splash| !splash.removed()).then(Instant::now);
            let _ = std::fs::remove_file(&unfinished);
        }
        if let (Some(splash), Some(since)) = (&splash, covered)
            && since.elapsed() >= HAND_OVER
        {
            splash.remove();
            covered = None;
            log::warn!("startup: the Home app did not cover the splash in {HAND_OVER:?}");
        }
    }
    // A request to end before the boot work is not a crash of the boot work.
    let _ = std::fs::remove_file(&unfinished);
    Ok(())
}

/// The launch requests do not wait, because AMD waits up to 5 seconds for the answer of a running service.
struct Launches<'a> {
    app: &'a Application,
    /// The app ID of each request, and true for the Home app.
    pending: HashMap<LaunchId, (String, bool)>,
    /// The time of the last launch of each app that AMD accepted.
    passed: HashMap<String, Instant>,
    /// The count of the starts that did not open the Home app.
    attempts: Option<PathBuf>,
}

impl Launches<'_> {
    fn start_service(&mut self, id: &str) {
        let request = shared::start_service(self.app, id);
        self.requested(id, false, request);
    }

    /// `entry` is the entry point of the request that Startup got.
    fn open_home(&mut self, id: &str, entry: Option<&str>) {
        let mut control = AppControl::new(id);
        // AMD then shows no launch screen with a spinner until the app shows a window.
        control.extra_data.add("__NO_LOADING_LAUNCH", "enable");
        if id == HomeApp::SAMSUNG
            && let Some(entry) = entry
        {
            control.extra_data.add(ENTRY_POINT, entry);
        }
        let request = control.send_launch_request_async(self.app);
        self.requested(id, true, request);
    }

    fn requested(&mut self, id: &str, home: bool, request: tizenforge_app::Result<LaunchId>) {
        match request {
            Ok(request) => {
                log::info!("startup: requested {id} at {:.1} s", uptime());
                self.pending.insert(request, (id.to_string(), home));
            }
            Err(e) => self.failed(id, home, &e.to_string()),
        }
    }

    fn finish(&mut self, request: LaunchId, result: AppControlResult) {
        let Some((id, home)) = self.pending.remove(&request) else {
            return;
        };
        if result != AppControlResult::None {
            self.failed(&id, home, &format!("{result:?}"));
            return;
        }
        self.passed.insert(id, Instant::now());
        if home && let Some(attempts) = &self.attempts {
            let _ = std::fs::remove_file(attempts);
        }
    }

    /// Samsung Home is the way back when the chosen app is gone or broken. AMD can refuse one of many fast launches of
    /// an app that starts, so a refusal counts only when no other launch of the app passed recently or waits.
    fn failed(&mut self, id: &str, home: bool, error: &str) {
        log::warn!("startup: cannot start {id}: {error}");
        let waits = self.pending.values().any(|(other, _)| other == id);
        let passed = self.passed.get(id).is_some_and(|at| at.elapsed() < RECENT_LAUNCH);
        if home && id != HomeApp::SAMSUNG && !waits && !passed {
            self.open_home(HomeApp::SAMSUNG, None);
        }
    }
}

/// AMD does not start a service again after it ends when the installer lost its `auto-restart` flag. The Home key service of System
/// opens the Home app without this app, so a Home press that comes here can mean that the service does not run.
/// System starts its other services again, but nothing else starts System.
fn restart(launches: &mut Launches, id: &str) {
    if ApplicationManager::is_running(id).is_ok_and(|running| !running)
        && ApplicationManager::installed_application(id).is_ok_and(|app| app.is_some())
    {
        log::warn!("startup: {id} does not run, so this app starts it");
        launches.start_service(id);
    }
}

/// Waits for the boot reconcile pass only when the root service expects one. Returns false on a timeout.
fn wait_for_reconcile(expected: &Path, done: &Path, timeout: Duration) -> bool {
    if !expected.exists() {
        return true;
    }
    let deadline = Instant::now() + timeout;
    loop {
        if done.exists() {
            return true;
        }
        if Instant::now() >= deadline {
            log::warn!("startup: the root reconcile did not finish in {timeout:?}");
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// AMD starts the on-boot services about 30 seconds after the Home app, so this app starts them earlier.
fn start_services(launches: &mut Launches, off: &BTreeSet<String>) {
    let apps = ApplicationManager::installed_applications().unwrap_or_else(|e| {
        log::warn!("startup: cannot read the apps: {e}");
        Vec::new()
    });
    let wanted = |app: &ApplicationInfo| shared::starts_at_boot(app) && !app.is_preload && !off.contains(&app.application_id);
    apps.into_iter().filter(wanted).for_each(|app| launches.start_service(&app.application_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samsung_home_opens_while_it_has_the_home_key() {
        let open = |key: Option<&str>| home_to_open(key.map(Into::into), "org.example.launcher".into());
        assert_eq!(open(Some(HomeApp::SAMSUNG)), HomeApp::SAMSUNG);
        assert_eq!(open(Some("org.example.system.startup")), "org.example.launcher");
        assert_eq!(open(None), "org.example.launcher");
    }

    #[test]
    fn the_reconcile_wait_skips_without_the_expected_marker_and_finishes_on_done() {
        let dir = std::env::temp_dir().join(format!("tf-startup-reconcile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let expected = dir.join("expected");
        let done = dir.join("done");
        assert!(wait_for_reconcile(&expected, &done, Duration::from_millis(10)));
        std::fs::write(&expected, "").unwrap();
        let done_path = done.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::write(done_path, "").unwrap();
        });
        assert!(wait_for_reconcile(&expected, &done, Duration::from_secs(1)));
        writer.join().unwrap();
        std::fs::remove_file(&done).unwrap();
        assert!(!wait_for_reconcile(&expected, &done, Duration::from_millis(30)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_the_starts_until_the_home_app_opens() {
        let file = std::env::temp_dir().join(format!("tf-startup-attempts-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert_eq!([count_start(&file), count_start(&file), count_start(&file)], [0, 1, 2]);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(count_start(&file), 0);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn only_an_unfinished_boot_stops_the_next_boot_work() {
        let marker = std::env::temp_dir().join(format!("tf-boot-unfinished-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        assert!(boot_work_allowed(&marker, 220.0));
        assert!(!marker.exists(), "a first start before a power off leaves no marker");
        assert!(boot_work_allowed(&marker, 10.0) && marker.exists());
        assert!(!boot_work_allowed(&marker, 10.0), "the last boot did not finish");
        assert!(boot_work_allowed(&marker, 10.0), "the boot after that tries again");
        let _ = std::fs::remove_file(&marker);
    }
}
