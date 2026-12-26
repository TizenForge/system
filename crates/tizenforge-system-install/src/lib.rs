//! Wraps the APKs of an app and installs it. A root worker runs this code with `pkgcmd`, or an owner worker runs it with
//! the SDB installer when the TV has no root access. The files, their paths and their hashes are untrusted input.
mod package;
mod record;
mod sdb;

pub use record::{Record, answer, answer_of, cancel, copy_label, picture};
pub use sdb::{Sdb, SdbPackages, quote, with_loopback};

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tizenforge_apk_wrapper::{
    App, Device, INSTALLED_FILE, Icon, Installed, Keys, Limits, Options, PACKAGE_METADATA, Refusal, RsaKey, Runtime, build, decide,
    package_id,
};
use tizenforge_system_protocol::{Action, Apk, Phase, valid_id};

/// The caller of a request file of root is `root:<nonce>`. A Tizen app ID has no colon.
pub const ROOT_CALLER: &str = "root:";
const ATL: &str = "io.github.tizenforge.atl";
/// The caller draws the picture, so it has the size of an icon.
const ICON_BYTES: u64 = 1 << 20;
const ICON_PIXELS: u32 = 1024;
const CHUNK: usize = 1 << 20;
/// The TV needs space for its own files during an installation.
const RESERVE: u64 = 64 << 20;
/// The socket of the root service that reconciles the read-only code mounts.
pub const RECONCILE_SOCKET: &str = "/run/tizenforge-root-reconcile.sock";
/// The environment variable that overrides the reconcile socket path.
pub const RECONCILE_SOCKET_ENV: &str = "TIZENFORGE_RECONCILE_SOCKET";
const RECONCILE_TIMEOUT: Duration = Duration::from_secs(5);

/// Asks the root service to reconcile the read-only code mounts after a package change.
/// A missing socket means that the TV has no root service, so the caller continues.
pub fn reconcile_code_mounts() {
    send_reconcile_request("RUN");
}

/// Asks the root service to remove the read-only code mounts of one package before an update or removal.
pub fn unmount_code_mounts(package_id: &str) {
    send_reconcile_request(&format!("UNMOUNT {package_id}"));
}

fn send_reconcile_request(request: &str) {
    let socket = std::env::var_os(RECONCILE_SOCKET_ENV).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(RECONCILE_SOCKET));
    match request_reconcile(&socket, request) {
        Ok(reply) => log::info!("install: reconcile: {}", reply.lines().next().unwrap_or("done")),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            log::debug!("install: no reconcile socket at {}: {e}", socket.display());
        }
        Err(e) => log::warn!("install: cannot trigger the reconcile: {e}"),
    }
}

fn request_reconcile(socket: &Path, request: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(RECONCILE_TIMEOUT))?;
    stream.set_write_timeout(Some(RECONCILE_TIMEOUT))?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

/// A code for the client and a text with the reason.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str, pub String);

type Result<T> = std::result::Result<T, Failure>;

impl From<tizenforge_apk_wrapper::Error> for Failure {
    fn from(e: tizenforge_apk_wrapper::Error) -> Self {
        use tizenforge_apk_wrapper::Error::*;
        let code = match &e {
            Io(e) if is_cancel(e) => return cancelled(),
            Io(_) => "unavailable",
            Damaged(_) => "damaged",
            Limit(_) => "too-large",
            Signature(_) => "signature",
            Unsupported(_) => "unsupported",
            Key(_) => "no-key",
        };
        Self(code, e.to_string())
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        let code = match refusal {
            Refusal::OtherSigner | Refusal::OtherPackage => "other-signer",
            Refusal::Downgrade { .. } => "downgrade",
            Refusal::Abi | Refusal::MinSdk { .. } | Refusal::Watch => "incompatible",
        };
        Self(code, refusal.to_string())
    }
}

fn io(what: &str) -> impl Fn(io::Error) -> Failure {
    move |e| {
        if is_cancel(&e) {
            return cancelled();
        }
        Failure("unavailable", format!("{what}: {e}"))
    }
}

fn cancelled() -> Failure {
    Failure("cancelled", "the user cancelled the installation".into())
}

#[derive(Debug)]
struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}
impl std::error::Error for Cancelled {}

fn is_cancel(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Cancelled>())
}

/// The folders of the TV. The tests use temporary ones.
pub struct Places {
    /// The writable folder of each package.
    pub data: PathBuf,
    /// The installed packages.
    pub apps: PathBuf,
    /// Only root can read this folder. It holds the copy of the APK and the new package.
    pub work: PathBuf,
    /// Only root can read this folder. It holds the author and distributor keys.
    pub keys: PathBuf,
    /// `TizenForge.Loader.dll` and `libtfloader.so` of this package.
    pub host: PathBuf,
    /// Root puts the APKs of a request file in `<requests>/<nonce>`.
    pub requests: PathBuf,
}

impl Places {
    pub fn tv(system: &str) -> Self {
        let apps = Path::new("/opt/usr/apps");
        let root = Path::new("/opt/usr/tizenforge");
        let data = Path::new("/opt/usr/home/owner/apps_rw");
        Self {
            data: data.into(),
            requests: data.join(system).join("data/root"),
            apps: apps.into(),
            work: root.join("install"),
            keys: root.join("sign"),
            host: apps.join(system).join("bin"),
        }
    }

    /// The folders of the installer without root. The package has the public development keys, and the work folder is in
    /// the private data folder.
    pub fn owner(system: &str) -> Self {
        let tv = Self::tv(system);
        Self { work: tv.data.join(system).join("data/work"), keys: tv.apps.join(system).join("shared/res/tizenforge/sign"), ..tv }
    }

    /// A killed worker leaves the APK copy and the new package in the work folder.
    /// The next worker removes them at the start, before the folder serves a new job.
    pub fn clean_work(&self) {
        match fs::remove_dir_all(&self.work) {
            Ok(()) => log::info!("install: removed a work folder from a killed worker"),
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                log::warn!("install: cannot remove the work folder: {e}");
            }
            Err(_) => {}
        }
    }
}

/// The TV commands that need a real package manager.
pub trait PackageManager {
    fn install(&self, package: &Path, progress: &mut dyn FnMut(u8)) -> std::result::Result<(), String>;
    fn remove(&self, id: &str) -> std::result::Result<(), String>;
    /// The label of an app that the user can remove, and None for a package of the TV.
    fn user_app(&self, id: &str) -> std::result::Result<Option<String>, String>;
    fn enable(&self, id: &str, on: bool) -> std::result::Result<(), String>;
    /// The packages that contain this Android app. Without root, the manifest files of other packages are not readable.
    fn wrappers(&self, _android: &str) -> std::result::Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

pub use package::Pkgcmd;

pub enum Job {
    Install {
        /// The base APK and the splits of one app.
        files: Vec<Apk>,
        icon: Option<PathBuf>,
        /// The package of the app that asked.
        caller: String,
        /// The caller can install each app. Without this right it can only update itself.
        any: bool,
    },
    /// `Action::Remove`, `Action::Disable` or `Action::Enable`.
    Change { package: String, action: Action, caller: String },
}

/// Runs one job to its end. The result is in the record.
pub fn run(job: &Job, places: &Places, tv: &impl PackageManager, record: &mut Record) {
    let result = match job {
        Job::Install { files, icon, caller, any } => {
            record.describe(|s| s.caller = caller.clone());
            let files = (files.as_slice(), icon.as_deref());
            let result = install(files, (caller, *any), places, tv, record);
            let _ = fs::remove_dir_all(&places.work);
            result
        }
        Job::Change { package, action, caller } => {
            record.describe(|s| s.caller = caller.clone());
            change(package, *action, places, tv, record)
        }
    };
    let changes_mounts = match job {
        Job::Install { .. } => true,
        Job::Change { action, .. } => *action == Action::Remove,
    };
    match result {
        Ok(()) => {
            if changes_mounts {
                reconcile_code_mounts();
            }
            record.phase(Phase::Done);
        }
        Err(Failure(code, detail)) => {
            if changes_mounts {
                reconcile_code_mounts();
            }
            log::warn!("install: {code}: {detail}");
            record.fail(code, &detail);
        }
    }
}

fn change(id: &str, action: Action, places: &Places, tv: &impl PackageManager, record: &mut Record) -> Result<()> {
    if !valid_id(id) {
        return Err(Failure("denied", format!("{id} is not an Android app")));
    }
    let folder = places.apps.join(id);
    record.describe(|s| s.package = id.into());
    if !folder.exists() {
        return Err(Failure("not-installed", format!("{id} is not installed")));
    }
    if is_wrapper(&places.apps, id) {
        if let Ok(Some(app)) = installed(&folder) {
            record.describe(|s| s.name = app.package);
        }
    } else if action == Action::Remove {
        let label = tv.user_app(id).map_err(|e| Failure("unavailable", e))?;
        let label = label.ok_or_else(|| Failure("denied", format!("{id} belongs to the TV")))?;
        record.describe(|s| s.label = label);
    } else {
        return Err(Failure("denied", format!("{id} is not an Android app")));
    }
    record.describe(|s| s.action = action);
    // The user can disable the app again, so this needs no question.
    if action != Action::Enable {
        record.confirm(action).map_err(io("no answer"))?;
    }
    if action == Action::Remove {
        record.phase(Phase::Removing);
        unmount_code_mounts(id);
        return tv.remove(id).map_err(|e| Failure("remove-failed", e));
    }
    record.phase(Phase::Changing);
    tv.enable(id, action == Action::Enable).map_err(|e| Failure("change-failed", e))
}

fn install(
    (files, icon): (&[Apk], Option<&Path>),
    (caller, any): (&str, bool),
    places: &Places,
    tv: &impl PackageManager,
    record: &mut Record,
) -> Result<()> {
    record.phase(Phase::Copying);
    let mut sources = Vec::new();
    let mut size = 0;
    for file in files {
        let source = open_source(Path::new(&file.path), caller, places)?;
        let length = source.metadata().map_err(io("cannot read the APK"))?.size();
        size += length;
        sources.push((source, length, &file.sha256));
    }
    let icon = match icon {
        Some(path) => Icon::Png(read_icon(open_source(path, caller, places)?)?),
        None => Icon::FromApk,
    };
    if size > Limits::default().apk_size {
        return Err(Failure("too-large", "the app is too large".into()));
    }
    private_folder(&places.work).map_err(io("cannot create the work folder"))?;
    // The copies, the new package and the installed files are on the same file system.
    if free(&places.work).map_err(io("cannot read the free space"))? < 3 * size + RESERVE {
        return Err(Failure("no-space", "the TV has too little free space".into()));
    }

    let (mut copies, mut done) = (Vec::new(), 0);
    for (source, length, sha256) in &mut sources {
        let target = places.work.join(format!("{}.apk", copies.len()));
        let mut progress = Progress { record, done, size };
        copies.push(copy_checked(source, &target, *length, sha256, &mut progress)?);
        // The open file keeps the data, and the space is free again after the build.
        let _ = fs::remove_file(&target);
        done += *length;
    }

    record.phase(Phase::Verifying);
    let app = App::open(copies, &Limits::default())?;
    record.check().map_err(io("cancel"))?;
    let info = app.info();
    let id = package_id(&info.package)?;
    record.describe(|s| {
        s.package = id.clone();
        s.label = info.label.clone();
        s.name = info.package.clone();
        s.version = info.version_name.clone();
    });
    if !any && caller != id {
        return Err(Failure("denied", format!("{caller} can only update itself")));
    }
    let wrappers = tv.wrappers(&info.package).map_err(|e| Failure("unavailable", e))?;
    let other = other_wrapper(&places.apps, &info.package, &id).or_else(|| wrappers.into_iter().find(|other| *other != id));
    if let Some(other) = other {
        return Err(Failure("managed", format!("{other} already contains {}", info.package)));
    }
    if places.apps.join(&id).exists() && !is_wrapper(&places.apps, &id) {
        return Err(Failure("managed", format!("the Tizen app {id} has the name of this Android app")));
    }
    let installed = installed(&places.apps.join(&id))?;
    let action = match decide(info, installed.as_ref(), &Device::TV)? {
        tizenforge_apk_wrapper::Action::Install => Action::Install,
        tizenforge_apk_wrapper::Action::Update => Action::Update,
        tizenforge_apk_wrapper::Action::Reinstall => Action::Reinstall,
    };
    log::info!("install: {action:?} {} {} as {id}", info.package, info.version_code);
    if caller.starts_with(ROOT_CALLER) {
        // The user started the request of root on the computer, and root can install each package.
        record.describe(|s| s.action = action);
    } else {
        let png = match &icon {
            Icon::Png(png) => Some(png.clone()),
            Icon::FromApk => app.square_icon()?.or(app.icon()?),
            Icon::None => None,
        };
        if let Some(png) = png {
            record.picture(&png);
        }
        record.confirm(action).map_err(io("no answer"))?;
        record.no_picture();
    }

    record.phase(Phase::Building);
    let atl = places.apps.join(ATL).join("shared/res");
    if !atl.join("atl").is_dir() {
        return Err(Failure("no-runtime", "the ATL package is not installed".into()));
    }
    let (author, distributor) = (key(places, "author")?, key(places, "distributor")?);
    let (host_dll, elf_loader) = (places.host.join("TizenForge.Loader.dll"), places.host.join("libtfloader.so"));
    let options = Options {
        runtime: Runtime { host_dll: &host_dll, elf_loader: &elf_loader, atl_root: atl.to_str().expect("the path of the TV is UTF-8") },
        icon,
        art_options: Vec::new(),
    };
    let package = places.work.join(format!("{id}.tpk"));
    let keys = Keys { author: &author, distributor: &distributor };
    let output = Output { file: create(&package).map_err(io("cannot create the package"))?, record, written: 0, expected: size };
    build(&app, &options, &keys, output)?;
    drop(app);

    record.check().map_err(io("cancel"))?;
    record.phase(Phase::Installing);
    unmount_code_mounts(&id);
    tv.install(&package, &mut |percent| record.percent(percent)).map_err(|e| Failure("install-failed", e))
}

/// Opens the file of the caller. The root worker can read each file, so the real path must be in the folder of the caller.
fn open_source(path: &Path, caller: &str, places: &Places) -> Result<File> {
    let denied = || Failure("denied", "the APK is not in the data folder of the caller".into());
    let nonce = caller.strip_prefix(ROOT_CALLER);
    let folder = match nonce {
        Some(nonce) if !nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_digit()) => places.requests.join(nonce),
        None if valid_id(caller) => places.data.join(caller),
        _ => return Err(denied()),
    };
    // Without O_NONBLOCK, the open of a pipe waits for a writer.
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => Failure("unreadable", "the installer cannot read the file of the caller".into()),
        _ => denied(),
    })?;
    // The owner service can write in its folder, so a file of a root request must belong to root.
    if nonce.is_some() && !file.metadata().is_ok_and(|m| m.uid() == 0) {
        return Err(denied());
    }
    let folder = fs::canonicalize(folder).map_err(|_| denied())?;
    // The path of the open file, so a later change of a symbolic link has no effect.
    let real = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).map_err(|_| denied())?;
    if !real.starts_with(&folder) || !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(denied());
    }
    Ok(file)
}

fn read_icon(file: File) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(ICON_BYTES + 1).read_to_end(&mut data).map_err(io("cannot read the icon"))?;
    let side = |at: usize| {
        let bytes = data.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes)).filter(|side| (1..=ICON_PIXELS).contains(side))
    };
    // The header of each PNG file starts with these bytes, and the width and the height follow.
    let valid =
        data.len() as u64 <= ICON_BYTES && data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && side(16).is_some() && side(20).is_some();
    valid.then_some(data).ok_or_else(|| Failure("icon", "the icon is not a small PNG picture".into()))
}

/// The progress of the copy of all files.
struct Progress<'a> {
    record: &'a mut Record,
    /// The size of the files before this one.
    done: u64,
    size: u64,
}

fn copy_checked(source: &mut File, target: &Path, size: u64, sha256: &str, progress: &mut Progress) -> Result<File> {
    let mut copy = create(target).map_err(io("cannot create the copy"))?;
    let (mut digest, mut done) = (Sha256::new(), 0);
    let mut buffer = vec![0; CHUNK];
    loop {
        progress.record.check().map_err(io("cancel"))?;
        let count = source.read(&mut buffer).map_err(io("cannot read the APK"))?;
        if count == 0 {
            break;
        }
        done += count as u64;
        if done > size {
            return Err(Failure("changed", "the APK changed during the copy".into()));
        }
        digest.update(&buffer[..count]);
        copy.write_all(&buffer[..count]).map_err(io("cannot copy the APK"))?;
        progress.record.percent(percent(progress.done + done, progress.size));
    }
    let found: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if found != sha256 {
        return Err(Failure("changed", "the APK has another SHA-256".into()));
    }
    copy.seek(SeekFrom::Start(0)).map_err(io("cannot read the copy"))?;
    Ok(copy)
}

/// The app in an installed wrapper. A wrapper without `apk.json` has no known signer, so nothing can replace it.
fn installed(folder: &Path) -> Result<Option<Installed>> {
    if !folder.exists() {
        return Ok(None);
    }
    fs::read_to_string(folder.join(INSTALLED_FILE))
        .ok()
        .and_then(|text| Installed::from_json(&text))
        .map(Some)
        .ok_or_else(|| Failure("other-signer", "the signer of the installed app is not known".into()))
}

/// A wrapper has its APK as `shared/res/app/<package ID>.apk`, and each app can read `shared/res`.
pub fn is_wrapper(apps: &Path, id: &str) -> bool {
    valid_id(id) && apps.join(id).join(format!("shared/res/app/{id}.apk")).is_file()
}

/// Another package can declare the same Android app with another ID. Two copies would have separate data.
fn other_wrapper(apps: &Path, package: &str, id: &str) -> Option<String> {
    let entry = format!("key=\"{PACKAGE_METADATA}\" value=\"{package}\"");
    fs::read_dir(apps).ok()?.flatten().find_map(|app| {
        let name = app.file_name().into_string().ok()?;
        let manifest = (name != id).then(|| fs::read_to_string(app.path().join("tizen-manifest.xml")).ok())??;
        manifest.contains(&entry).then_some(name)
    })
}

fn key(places: &Places, role: &str) -> Result<RsaKey> {
    let read = |end: &str| {
        let path = places.keys.join(format!("{role}{end}"));
        fs::read(&path).map_err(|e| Failure("no-key", format!("cannot read {role}{end}: {e}")))
    };
    RsaKey::from_pkcs8(&read(".key")?, vec![read(".0.der")?, read(".1.der")?]).map_err(|e| Failure("no-key", e.to_string()))
}

fn private_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::DirBuilder::new().mode(0o700).create(path)
}

fn create(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
}

fn free(path: &Path) -> io::Result<u64> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs64>::uninit();
    // SAFETY: The path ends with a null byte, and statvfs64 fills the structure when it returns 0.
    let stat = unsafe {
        if libc::statvfs64(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        stat.assume_init()
    };
    #[allow(clippy::unnecessary_cast)] // The width of the fields depends on the target.
    Ok(stat.f_bavail as u64 * stat.f_frsize as u64)
}

fn percent(done: u64, size: u64) -> u8 {
    (done * 100 / size.max(1)).min(100) as u8
}

/// Counts the bytes of the package for the progress, and stops the build after a cancel.
struct Output<'a> {
    file: File,
    record: &'a mut Record,
    written: u64,
    expected: u64,
}

impl Write for Output<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.record.check()?;
        let count = self.file.write(data)?;
        self.written += count as u64;
        // The package is not larger than the APK by much, but the size is not known before the end.
        self.record.percent(percent(self.written, self.expected).min(99));
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for Output<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

#[cfg(test)]
mod tests;
