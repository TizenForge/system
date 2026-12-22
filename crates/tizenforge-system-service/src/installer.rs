//! Installs Android apps. The owner service checks the caller, and a root worker does the work.
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tizenforge_apk_wrapper::{Limits, Requests};
use tizenforge_app::{AppControl, Application, Bundle, Event, LaunchId};
use tizenforge_packages::ApplicationManager;
use tizenforge_system_install::{Job, Pkgcmd, Places, ROOT_CALLER, Record, answer, cancel, is_wrapper, run as run_job};
use tizenforge_system_protocol::{Action, Apk, Install, InstallRequest, Phase, encode_install};

/// The first worker after a TV start waits for the root bootstrap.
const START: Duration = Duration::from_secs(30);

/// Tizen rejects a launch while the previous instance ends, so a new launch is tried for this time.
const RETRY: Duration = Duration::from_secs(5);
const RETRY_STEP: Duration = Duration::from_millis(200);

/// One launch of an app of this package, after the end of its previous instance.
pub struct Launch {
    control: AppControl,
    since: Instant,
    next: Instant,
    sent: Option<LaunchId>,
}

impl Launch {
    pub fn new(control: AppControl) -> Self {
        let now = Instant::now();
        Self { control, since: now, next: now, sent: None }
    }

    /// Sends the request when the app does not run. The service calls this often.
    pub fn send(&mut self, app: &Application) -> tizenforge_app::Result<()> {
        if self.sent.is_some() || Instant::now() < self.next {
            return Ok(());
        }
        let id = self.control.application_id.as_deref().unwrap_or_default();
        if self.since.elapsed() < RETRY && ApplicationManager::is_running(id).unwrap_or(false) {
            return Ok(());
        }
        self.sent = Some(self.control.send_launch_request_async(app)?);
        Ok(())
    }

    pub fn is(&self, launch: LaunchId) -> bool {
        self.sent == Some(launch)
    }

    /// Tizen rejected the request. Returns false when it is too late for another one.
    pub fn again(&mut self) -> bool {
        self.sent = None;
        self.next = Instant::now() + RETRY_STEP;
        self.since.elapsed() < RETRY
    }
}

/// Present after this service started a job.
pub struct Started {
    job: u64,
    at: Instant,
    worker: Launch,
    dialog: Option<Launch>,
}

/// The dialog must be visible after this time. Without it nobody can answer.
const DIALOG: Duration = Duration::from_secs(10);

/// Opens the dialog when the worker waits for the user. The service calls this often while a job runs.
pub fn ask(app: &Application, dir: &Path, started: &mut Option<Started>) {
    let now = state(app, dir, started);
    let Some(s) = started else { return };
    if now.job != s.job || now.phase.is_final() {
        *started = None;
        return;
    }
    if let Err(e) = s.worker.send(app) {
        log::warn!("system: installer launch failed: {e}");
        fail(dir, s.job, "the installer did not start");
        return;
    }
    if now.phase != Phase::Confirming {
        return;
    }
    let id = format!("{}.confirm", app.package_id());
    let dialog = s.dialog.get_or_insert_with(|| Launch::new(AppControl::new(id.as_str())));
    if let Err(e) = dialog.send(app) {
        log::warn!("system: no dialog for job {}: {e}", s.job);
        refuse(dir, s.job);
    } else if dialog.since.elapsed() > DIALOG && !ApplicationManager::is_running(&id).unwrap_or(true) {
        // The first answer counts, so this has no effect after a decision of the user.
        refuse(dir, s.job);
    }
}

/// The request file of `tizenforge install`, see "Requests of root" in docs/android-apps.md.
const REQUEST: &str = "install.request";
const REQUEST_BYTES: u64 = 64 << 10;

/// True while a request file waits for the end of a job.
pub fn requested(dir: &Path) -> bool {
    dir.join(REQUEST).exists()
}

/// Starts the job of a request file of root. A running job keeps the file until its end.
pub fn root_request(app: &Application, dir: &Path, started: &mut Option<Started>) {
    let path = dir.join(REQUEST);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return };
    let now = state(app, dir, started);
    if !now.phase.is_final() {
        return;
    }
    // Only root can write a file that root owns, so the file comes from a person with root access.
    let text = (meta.is_file() && meta.uid() == 0 && meta.len() <= REQUEST_BYTES).then(|| std::fs::read_to_string(&path).ok()).flatten();
    if let Err(e) = std::fs::remove_file(&path) {
        log::warn!("system: cannot remove {REQUEST}: {e}");
    }
    let Some(text) = text else {
        log::warn!("system: {REQUEST} does not belong to root");
        return;
    };
    let (nonce, request) = parse_request(&text);
    let caller = format!("{ROOT_CALLER}{}", nonce.unwrap_or_default());
    let result = request.and_then(|request| {
        log::info!("system: request of root {caller}");
        start(app, dir, started, &caller, Right::ALL, &request, now.job).map_err(|code| format!("the job did not start: {code}"))
    });
    if let Err(detail) = result {
        log::warn!("system: {REQUEST}: {detail}");
        let job = next_job(now.job);
        match Record::create(dir, job) {
            Ok(mut record) => {
                record.describe(|s| s.caller = caller);
                record.fail("invalid", &detail);
            }
            Err(e) => log::warn!("system: cannot write the state of the installation: {e}"),
        }
    }
}

/// Lines `tizenforge-install 1`, `nonce <number>`, `apk <path> <sha256>` for each APK with the base first, and an
/// optional `icon <path>`.
fn parse_request(text: &str) -> (Option<u64>, Result<InstallRequest, String>) {
    let mut lines = text.lines();
    if lines.next() != Some("tizenforge-install 1") {
        return (None, Err("the request has an unknown format".into()));
    }
    let Some(nonce) = lines.next().and_then(|line| line.strip_prefix("nonce ")).and_then(|n| n.parse().ok()) else {
        return (None, Err("the request has no nonce".into()));
    };
    let (mut files, mut icon) = (Vec::new(), None);
    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields.as_slice() {
            ["apk", path, sha256] if icon.is_none() => files.push(Apk { path: (*path).into(), sha256: (*sha256).into() }),
            ["icon", path] if icon.is_none() => icon = Some((*path).to_string()),
            [""] => {}
            _ => return (Some(nonce), Err(format!("the request has an invalid line: {line}"))),
        }
    }
    if files.is_empty() {
        return (Some(nonce), Err("the request names no APK".into()));
    }
    (Some(nonce), Ok(InstallRequest::Install { files, icon }))
}

fn refuse(dir: &Path, job: u64) {
    if let Err(e) = answer(dir, job, false) {
        log::warn!("system: cannot answer job {job}: {e}");
    }
}

/// What a caller can change. The user confirms each installation and each removal on the TV.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Right {
    /// Install each Android app.
    pub install: bool,
    /// Remove each Android app. With `manage`, also each other app that the user installed.
    pub remove: bool,
    /// Disable and enable each Android app.
    pub manage: bool,
    /// Update the app itself.
    pub own: bool,
}

impl Right {
    const ALL: Right = Right { install: true, remove: true, manage: true, own: true };
}

/// Apps of the site that can install each Android app, separated by commas.
fn installers() -> impl Iterator<Item = &'static str> {
    option_env!("TF_SYSTEM_INSTALLERS").unwrap_or_default().split(',').filter(|id| !id.is_empty())
}

/// An Android app gets the rights that Android gives it, for example a store that asks for `REQUEST_INSTALL_PACKAGES`.
pub fn right(caller: &str, launcher: &str, apps: &Path) -> Right {
    if caller == launcher || installers().any(|id| id == caller) {
        Right::ALL
    } else if is_wrapper(apps, caller) {
        let requests = requests(&apps.join(caller).join(format!("shared/res/app/{caller}.apk")));
        Right { install: requests.install, remove: requests.remove, manage: false, own: true }
    } else {
        Right::default()
    }
}

/// Reads the base APK in the wrapper of the caller. The installation verified its signature.
fn requests(base: &Path) -> Requests {
    let read = std::fs::File::open(base)
        .map_err(|e| e.to_string())
        .and_then(|file| Requests::read(file, &Limits::default()).map_err(|e| e.to_string()));
    read.unwrap_or_else(|e| {
        log::warn!("system: cannot read {}: {e}", base.display());
        Requests::default()
    })
}

/// The state, corrected when the worker ended without a result.
fn state(app: &Application, dir: &Path, started: &Option<Started>) -> Install {
    let mut install = Record::read(dir);
    // No worker runs for the other questions.
    if install.phase.is_final() || !install.action.is_installation() {
        return install;
    }
    let starting = started.as_ref().is_some_and(|s| s.job == install.job && s.at.elapsed() < START);
    let waits = starting && install.phase == Phase::Queued;
    let running = ApplicationManager::is_running(&worker_id(app)).unwrap_or(true);
    if !waits && !running {
        // The worker can write its result between the first read and the check.
        install = Record::read(dir);
        if !install.phase.is_final() {
            fail(dir, install.job, end_reason(install.phase));
            install = Record::read(dir);
        }
    }
    install
}

/// The root bootstrap of the worker needs the SDB port of the TV, and `sdbd` serves one computer at a time.
fn end_reason(phase: Phase) -> &'static str {
    if phase != Phase::Queued {
        return "the installer ended without a result";
    }
    let tables = ["/proc/net/tcp", "/proc/net/tcp6"];
    if tables.iter().any(|path| std::fs::read_to_string(path).is_ok_and(|table| other_computer(&table))) {
        "another computer uses the SDB connection of the TV"
    } else {
        "the installer got no root access"
    }
}

/// Finds a connection to port 26101 that does not come from the TV itself.
fn other_computer(table: &str) -> bool {
    const ESTABLISHED: &str = "01";
    const LOOPBACK: [&str; 3] = ["0100007F", "0000000000000000FFFF00000100007F", "00000000000000000000000001000000"];
    table.lines().any(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let (Some(local), Some(remote), Some(state)) = (fields.next(), fields.next(), fields.next()) else {
            return false;
        };
        let (Some((own, port)), Some((peer, _))) = (local.split_once(':'), remote.split_once(':')) else {
            return false;
        };
        port == "65F5" && state == ESTABLISHED && peer != own && !LOOPBACK.contains(&peer)
    })
}

fn fail(dir: &Path, job: u64, detail: &str) {
    Record::resume(dir, job).fail("unavailable", detail);
}

fn worker_id(app: &Application) -> String {
    format!("{}.install", app.package_id())
}

/// Returns the reply.
pub fn handle(
    app: &Application,
    dir: &Path,
    started: &mut Option<Started>,
    (caller, right): (&str, Right),
    id: u64,
    request: Result<InstallRequest, &'static str>,
) -> Bundle {
    let result = request.and_then(|request| {
        if let Some(code) = refusal(&request, right, &Places::tv(app.package_id()).apps) {
            return Err(code);
        }
        let now = state(app, dir, started);
        match &request {
            InstallRequest::Status => Ok(now),
            InstallRequest::Cancel { job } => {
                if *job == now.job && !now.phase.is_final() && now.action.is_installation() {
                    cancel(dir, *job).map_err(|_| "unavailable")?;
                }
                Ok(now)
            }
            _ if !now.phase.is_final() => Err("busy"),
            InstallRequest::Remove { package } | InstallRequest::Disable { package }
                if package == app.package_id() || crate::startup::Startup::new(app.package_id(), dir).protects(package) =>
            {
                Err("home")
            }
            _ => start(app, dir, started, caller, right, &request, now.job),
        }
    });
    encode_install(id, result.as_ref().map_err(|code| *code))
}

fn refusal(request: &InstallRequest, right: Right, apps: &Path) -> Option<&'static str> {
    let allowed = match request {
        InstallRequest::Remove { package } => right.manage || right.remove && is_wrapper(apps, package),
        InstallRequest::Disable { .. } | InstallRequest::Enable { .. } => right.manage,
        _ => right != Right::default(),
    };
    (!allowed).then_some("denied")
}

/// The clock of the TV can go back, but a job must not have the number of an older one.
pub fn next_job(last: u64) -> u64 {
    let clock = SystemTime::now().duration_since(UNIX_EPOCH);
    clock.map_or(0, |t| t.as_secs()).max(last + 1)
}

fn start(
    app: &Application,
    dir: &Path,
    started: &mut Option<Started>,
    caller: &str,
    right: Right,
    request: &InstallRequest,
    last: u64,
) -> Result<Install, &'static str> {
    let job = next_job(last);
    let record = Record::create(dir, job).map_err(|e| {
        log::warn!("system: cannot write the state of the installation: {e}");
        "unavailable"
    })?;
    let mut control = AppControl::new(worker_id(app));
    control.extra_data = request.encode(job);
    control.extra_data.add("caller", caller);
    control.extra_data.add("any", right.install.to_string());
    log::info!("system: job {job} of {caller}");
    // `ask` sends the launch.
    *started = Some(Started { job, at: Instant::now(), worker: Launch::new(control), dialog: None });
    Ok(record.state().clone())
}

/// Tizen refused the launch of the worker or of the dialog.
pub fn launch_failed(dir: &Path, started: &mut Option<Started>, launch: LaunchId) {
    let Some(s) = started else { return };
    if s.worker.sent == Some(launch) {
        if !s.worker.again() {
            fail(dir, s.job, "the installer did not start");
            *started = None;
        }
    } else if let Some(dialog) = s.dialog.as_mut().filter(|d| d.sent == Some(launch))
        && !dialog.again()
    {
        refuse(dir, s.job);
    }
}

/// The caller and its right come from the owner service, and only that service can start a job.
fn job(package: &str, caller: Option<&str>, data: &Bundle) -> Option<(u64, Job)> {
    if caller != Some(package) {
        return None;
    }
    let number = data.get("id")?.parse().ok()?;
    let caller: String = data.get("caller")?.into();
    let (package, action) = match InstallRequest::decode(data)?.ok()? {
        InstallRequest::Install { files, icon } => {
            let job = Job::Install { files, icon: icon.map(Into::into), caller, any: data.get("any")? == "true" };
            return Some((number, job));
        }
        InstallRequest::Remove { package } => (package, Action::Remove),
        InstallRequest::Disable { package } => (package, Action::Disable),
        InstallRequest::Enable { package } => (package, Action::Enable),
        _ => return None,
    };
    let job = Job::Change { package, action, caller };
    Some((number, job))
}

/// Requires the root context to install packages.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("the installer requires the root context".into());
    }
    let places = Places::tv(app.package_id());
    places.clean_work();
    let dir = places.data.join(app.package_id()).join("data");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.stopped() && Instant::now() < deadline {
        for event in app.wait(deadline.saturating_duration_since(Instant::now()))? {
            let Event::AppControl(control) = event else {
                continue;
            };
            let caller = control.caller_application_id();
            if caller == Some(app.package_id()) && control.extra_data.get("op") == Some("tile") {
                // The owner names an installed app that was the Home app.
                if let Some(home) = control.extra_data.get("app") {
                    crate::tile::add(home);
                }
                return Ok(());
            }
            if let Some((number, job)) = job(app.package_id(), caller, &control.extra_data) {
                let mut record = Record::resume(&dir, number);
                run_job(&job, &places, &Pkgcmd, &mut record);
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_and_android_stores_install_each_app() {
        let launcher = "org.test.launcher";
        let apps = std::env::temp_dir().join(format!("tizenforge-right-{}", std::process::id()));
        let shared = apps.join("org.example.app/shared/res/app");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("org.example.app.apk"), b"").unwrap();
        std::fs::create_dir_all(apps.join("org.other/shared/res/app")).unwrap();
        let own = Right { own: true, ..Right::default() };
        assert_eq!(right(launcher, launcher, &apps), Right::ALL);
        assert_eq!(right("org.example.app", launcher, &apps), own);
        assert_eq!(right("org.other", launcher, &apps), Right::default());
        let remove = InstallRequest::Remove { package: "org.example.app".into() };
        let disable = InstallRequest::Disable { package: "a".into() };
        let store = Right { install: true, remove: true, ..own };
        assert_eq!(refusal(&remove, Right::ALL, &apps), None);
        assert_eq!(refusal(&remove, own, &apps), Some("denied"));
        assert_eq!(refusal(&remove, store, &apps), None);
        assert_eq!(refusal(&disable, store, &apps), Some("denied"));
        assert_eq!(refusal(&InstallRequest::Status, own, &apps), None);
        assert_eq!(refusal(&InstallRequest::Status, Right::default(), &apps), Some("denied"));
        let other = InstallRequest::Remove { package: "org.other".into() };
        assert_eq!(refusal(&other, store, &apps), Some("denied"), "a Tizen app");
        assert_eq!(refusal(&other, Right::ALL, &apps), None);
        std::fs::remove_dir_all(&apps).unwrap();
    }

    #[test]
    fn only_a_connection_of_another_computer_to_sdb_counts() {
        let used = |local: &str, remote: &str, state: &str| {
            other_computer(&format!("  sl  local_address remote_address st\n   6: {local} {remote} {state} 00000000:00000000\n"))
        };
        let pc = "0000000000000000FFFF00000B0200C0:DF8C";
        let sdb = "0000000000000000FFFF00000A0200C0:65F5";
        assert!(used(sdb, pc, "01"));
        assert!(used("0A0200C0:65F5", "0B0200C0:DF8C", "01"));
        assert!(!used("0000000000000000FFFF00000A0200C0:0016", pc, "01"));
        assert!(!used(sdb, pc, "06"));
        assert!(!used(sdb, "0000000000000000FFFF00000A0200C0:DF8C", "01"));
        assert!(!used("0100007F:65F5", "0100007F:DF8C", "01"));
        assert!(!other_computer(""));
    }

    #[test]
    fn a_request_of_root_names_its_nonce_and_its_files() {
        let sha = "0".repeat(64);
        let text = format!(
            "tizenforge-install 1\nnonce 42\napk /d/root/42/base.apk {sha}\napk /d/root/42/split_a.apk {sha}\nicon /d/root/42/i.png\n"
        );
        let (nonce, request) = parse_request(&text);
        assert_eq!(nonce, Some(42));
        let Ok(InstallRequest::Install { files, icon }) = request else { panic!("{request:?}") };
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["/d/root/42/base.apk", "/d/root/42/split_a.apk"]);
        assert_eq!(icon.as_deref(), Some("/d/root/42/i.png"));
        assert!(parse_request("tizenforge-install 2\nnonce 1\n").1.is_err());
        assert_eq!(parse_request("tizenforge-install 1\nnonce 1\n"), (Some(1), Err("the request names no APK".into())));
        assert!(parse_request(&format!("tizenforge-install 1\nnonce 1\napk /a b {sha}\n")).1.is_err());
        assert!(parse_request(&format!("tizenforge-install 1\nnonce 1\nicon /i\napk /a {sha}\n")).1.is_err());
    }

    #[test]
    fn the_worker_accepts_jobs_of_its_own_package_only() {
        let file = Apk { path: "/a".into(), sha256: "0".repeat(64) };
        let mut data = InstallRequest::Install { files: vec![file], icon: None }.encode(4);
        data.add("caller", "org.store");
        data.add("any", "false");
        assert!(job("org.test.system", Some("org.other"), &data).is_none());
        assert!(job("org.test.system", None, &data).is_none());
        let (number, parsed) = job("org.test.system", Some("org.test.system"), &data).unwrap();
        assert_eq!(number, 4);
        assert!(matches!(parsed, Job::Install { any: false, caller, .. } if caller == "org.store"));
    }
}
