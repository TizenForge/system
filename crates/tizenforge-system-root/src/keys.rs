//! Opens the Home app that Startup chose, directly on the Home key. Without this service, the TV starts Startup, and
//! Startup starts the chosen app. Samsung's AMD plugin makes a synchronous call to WebAppService for each start, and
//! the second of two starts close together sometimes waits 1 s.
//!
//! The service takes each remote control with `EVIOCGRAB` and gives the compositor a uinput copy of it. The copy
//! sends all keys except Home.
//!
//! While Samsung Home is the chosen Home app, the service gives the remote controls back and the TV handles Home.
//!
//! A Home key that the user holds for [`HOLD`] opens Samsung Home and ends the chosen Home app. AMD accepts a launch
//! of an app that hangs, so this is the way out of a Home app that does not answer.
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_char, c_int, c_ulong};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_packages::HomeApp;
use tizenforge_sys::{aul, bundle};
use tizenforge_system::Vconf;
use tizenforge_system_core::keys::{OFF, set_escape};
use tizenforge_system_core::startup::Startup;
use tizenforge_system_core::{data, uptime};

/// The code of the Home key on the remote controls of the TV.
pub const HOME: u16 = 63;
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_MSC: u16 = 4;
const KEY_CNT: usize = 0x300;
/// The phys of the copies. The scan skips a device with it.
const COPY_PHYS: &str = "tizenforge-remote-copy";
/// The remote controls. Samsung's own uinput devices also have Home, and other services write to them.
const REMOTES: &[&str] =
    &["wt61p807 rc device", "Smart Control", "Smart Control 2016", "Smart Control 2016 Keyboard", "Remote-Input(Keyboard)"];
const REMOTE_PHYS: &str = "wt61p807/";
const OWNER: u32 = 5001;
/// The screen is off at this state of deviced and above. Then the TV must handle Home itself.
const LCD_OFF: i32 = 3;
const PM_STATE: &str = "memory/pm/state";
const HOME_APP: &str = "db/appfw/home_appid";
/// A Bluetooth remote connects after the start of the service.
const SCAN: Duration = Duration::from_secs(2);
const POLL: c_int = 500;
/// The grab waits until no key is down, because the compositor does not see the release of a key that is down.
const KEY_DOWN_WAIT: Duration = Duration::from_secs(5);
/// A Home press of this length opens Samsung Home.
pub const HOLD: Duration = Duration::from_secs(3);

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let package = crate::system(app);
    // The owner service keeps the choice of Startup in its data folder. A root app has another one.
    let dir = data(package);
    let startup = Startup::new(package, &dir);
    let startup_id = startup.id.clone();
    // The query of AMD writes two log lines, so the check every 2 s reads the setting that AMD reads.
    let is_home = || Vconf::get::<String>(HOME_APP).ok().flatten().is_some_and(|id| id == startup_id);
    let off = dir.join(OFF);
    // Samsung Home reads the Home key itself, so the TV must send the key to it.
    let samsung = || tizenforge_system_boot::home(&dir).is_some_and(|home| home == HomeApp::SAMSUNG);
    let wanted = || is_home() && !off.exists() && !samsung();
    let active = Arc::new(AtomicBool::new(wanted()));
    let stop = Arc::new(AtomicBool::new(false));
    let (requests, received) = channel();
    let shared = dir.clone();
    let worker = std::thread::Builder::new().name("keys-open".into()).spawn(move || open_home(&startup, &shared, &received))?;
    let input = {
        let (active, stop) = (active.clone(), stop.clone());
        std::thread::Builder::new().name("keys-input".into()).spawn(move || Remotes::default().run(&active, &stop, &requests))?
    };
    log::info!("system-keys: ready");
    let mut result = Ok(());
    while !app.stopped() && !input.is_finished() {
        active.store(wanted(), Ordering::Relaxed);
        match app.wait(SCAN) {
            Ok(events) if events.iter().any(|e| matches!(e, Event::Terminate)) => break,
            Ok(_) => {}
            Err(e) => {
                result = Err(e.into());
                break;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = input.join();
    let _ = worker.join();
    result
}

/// A Home press that the service took. On a failure, `copy` gets the press.
struct Request {
    copy: Arc<OwnedFd>,
    at: Instant,
    /// The user held Home for [`HOLD`].
    escape: bool,
}

fn open_home(startup: &Startup, dir: &Path, requests: &Receiver<Request>) {
    // A launch can wait seconds for an app that is slow, and an old press must not open Home over a newer app.
    let mut done: Option<Instant> = None;
    for request in requests {
        if !request.escape && done.is_some_and(|done| request.at < done) {
            log::info!("system-keys: dropped a Home press that came during a launch");
            continue;
        }
        let screen_off = Vconf::get::<i32>(PM_STATE).ok().flatten().is_some_and(|state| state >= LCD_OFF);
        let opened = match (screen_off, request.escape) {
            (true, _) => Err("the screen is off".to_string()),
            (false, true) => escape(startup, dir),
            (false, false) => open(startup),
        };
        done = Some(Instant::now());
        match opened {
            Ok((id, pid)) => log::info!("system-keys: opened {id} as {pid} in {:?}", request.at.elapsed()),
            Err(e) => {
                log::info!("system-keys: the TV handles Home, because {e}");
                if let Err(e) = press(&request.copy, HOME) {
                    log::warn!("system-keys: cannot send Home: {e}");
                }
            }
        }
    }
}

/// Sends a launch request to the Home app that Startup chose, as Startup does.
fn open(startup: &Startup) -> Result<(String, c_int), String> {
    let id = startup.current().map_err(|e| format!("there is no Home app: {e}"))?;
    launch(&id)
}

/// Opens Samsung Home, and then ends the chosen Home app, so that the next Home press starts it again.
fn escape(startup: &Startup, dir: &Path) -> Result<(String, c_int), String> {
    let home = startup.current().inspect_err(|e| log::warn!("system-keys: there is no Home app: {e}")).ok();
    log::warn!("system-keys: Home was held for {HOLD:?}, so the service opens Samsung Home");
    let opened = launch(HomeApp::SAMSUNG)?;
    if let Some(id) = home
        && id != HomeApp::SAMSUNG
        && let Ok(c_id) = CString::new(id.as_str())
    {
        // SAFETY: the ID is a valid C string.
        let pid = unsafe { aul::aul_app_get_pid_for_uid(c_id.as_ptr(), OWNER) }.map(|r| r.value).unwrap_or(-1);
        if pid > 0 {
            set_escape(dir, uptime());
            // SIGKILL also ends a stopped process. Only a positive pid names one process.
            // SAFETY: kill has no memory preconditions.
            if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
                log::warn!("system-keys: ended {id} as {pid}");
            }
        }
    }
    Ok(opened)
}

fn launch(id: &str) -> Result<(String, c_int), String> {
    let c_id = CString::new(id).map_err(|e| e.to_string())?;
    // SAFETY: the call takes no arguments, and the code below checks for null.
    let bundle = unsafe { bundle::bundle_create() }.map_err(|e| e.to_string())?.value;
    if bundle.is_null() {
        return Err("bundle_create failed".into());
    }
    // SAFETY: the ID is a valid C string, and the bundle is valid. AMD copies both.
    let pid = unsafe { aul::aul_launch_app_for_uid(c_id.as_ptr(), bundle, OWNER) }.map(|r| r.value);
    // SAFETY: this function owns the bundle, and nothing uses it after this.
    let _ = unsafe { bundle::bundle_free(bundle) };
    match pid {
        Ok(pid) if pid > 0 => Ok((id.to_string(), pid)),
        Ok(code) => Err(format!("AMD refused {id} with {code}")),
        Err(e) => Err(e.to_string()),
    }
}

/// A remote control that this service took.
struct Remote {
    name: String,
    source: File,
    copy: Arc<OwnedFd>,
    grabbed: bool,
    since: Instant,
    /// True while the copy has a Home press without its release.
    home_sent: bool,
    /// The time of a Home press that the service took, until its release or until it opens Samsung Home.
    home_down: Option<Instant>,
}

#[derive(Default)]
struct Remotes {
    by_node: HashMap<PathBuf, Remote>,
    /// The devices that the service cannot copy. The scan does not try them again.
    failed: HashSet<PathBuf>,
}

impl Remotes {
    fn run(mut self, active: &AtomicBool, stop: &AtomicBool, requests: &Sender<Request>) {
        let mut scanned: Option<Instant> = None;
        while !stop.load(Ordering::Relaxed) {
            if !active.load(Ordering::Relaxed) {
                self.release();
                std::thread::sleep(Duration::from_millis(POLL as u64));
                continue;
            }
            if scanned.is_none_or(|t| t.elapsed() >= SCAN) {
                scanned = Some(Instant::now());
                self.scan();
            }
            self.grab();
            self.forward(active, requests);
        }
    }

    /// The kernel ends the grab when the service closes a device, and it releases the keys of a copy that it removes.
    fn release(&mut self) {
        if !self.by_node.is_empty() {
            log::info!("system-keys: gave back {} remote controls", self.by_node.len());
        }
        self.by_node.clear();
        self.failed.clear();
    }

    fn scan(&mut self) {
        for device in devices() {
            if self.by_node.contains_key(&device.node) || self.failed.contains(&device.node) || !device.is_remote() {
                continue;
            }
            match Remote::open(&device) {
                Ok(remote) => {
                    log::info!("system-keys: copied {} {}", device.node.display(), device.name);
                    self.by_node.insert(device.node, remote);
                }
                Err(e) => {
                    log::warn!("system-keys: cannot copy {} {}: {e}", device.node.display(), device.name);
                    self.failed.insert(device.node);
                }
            }
        }
    }

    fn grab(&mut self) {
        let mut lost = Vec::new();
        for (node, remote) in self.by_node.iter_mut().filter(|(_, r)| !r.grabbed) {
            let down = keys_down(&remote.source).unwrap_or(false);
            if down && remote.since.elapsed() < KEY_DOWN_WAIT {
                continue;
            }
            // The compositor got these events from the device itself.
            if let Err(e) = drain(&remote.source) {
                log::info!("system-keys: lost {} {}: {e}", node.display(), remote.name);
                lost.push(node.clone());
                continue;
            }
            // SAFETY: the descriptor is open, and the argument is an integer.
            if unsafe { libc::ioctl(remote.source.as_raw_fd(), ioc(IOC_WRITE, b'E', 0x90, size_of::<c_int>()) as _, 1 as c_int) } == 0 {
                remote.grabbed = true;
                log::info!("system-keys: took {} {}", node.display(), remote.name);
            } else {
                let e = io::Error::last_os_error();
                if remote.since.elapsed() >= KEY_DOWN_WAIT {
                    log::warn!("system-keys: cannot take {}: {e}", node.display());
                    remote.since = Instant::now();
                }
            }
        }
        for node in lost {
            self.by_node.remove(&node);
        }
    }

    fn forward(&mut self, active: &AtomicBool, requests: &Sender<Request>) {
        self.check_held(requests);
        let nodes: Vec<PathBuf> = self.by_node.iter().filter(|(_, r)| r.grabbed).map(|(n, _)| n.clone()).collect();
        let mut fds: Vec<libc::pollfd> =
            nodes.iter().map(|n| libc::pollfd { fd: self.by_node[n].source.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        if fds.is_empty() {
            std::thread::sleep(Duration::from_millis(POLL as u64));
            return;
        }
        // SAFETY: the array lives until the call ends, and its length is right.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, POLL) } <= 0 {
            return;
        }
        for (node, fd) in nodes.iter().zip(&fds) {
            if fd.revents == 0 {
                continue;
            }
            let remote = self.by_node.get_mut(node).expect("a node from the map");
            if let Err(e) = remote.forward(active, requests) {
                log::info!("system-keys: lost {} {}: {e}", node.display(), remote.name);
                self.by_node.remove(node);
            }
        }
    }

    /// The kernel keeps the state of each key also during a grab, so a lost release does not give a false hold.
    fn check_held(&mut self, requests: &Sender<Request>) {
        for remote in self.by_node.values_mut() {
            if remote.home_down.is_none_or(|at| at.elapsed() < HOLD) {
                continue;
            }
            remote.home_down = None;
            if key_down(&remote.source, HOME).unwrap_or(false) {
                let _ = requests.send(Request { copy: remote.copy.clone(), at: Instant::now(), escape: true });
            }
        }
    }
}

/// What to do with an event of a remote control.
#[derive(Debug, PartialEq)]
pub enum Action {
    Send,
    Drop,
    /// Drop it, and open the Home app.
    Open,
}

/// The decision for one event. `home_sent` is true while the copy has a Home press without its release.
pub fn action(kind: u16, code: u16, value: i32, active: bool, home_sent: &mut bool) -> Action {
    if ![EV_SYN, EV_KEY, EV_REL, EV_MSC].contains(&kind) {
        return Action::Drop;
    }
    if kind != EV_KEY || code != HOME {
        return Action::Send;
    }
    match value {
        1 if active => Action::Open,
        1 => {
            *home_sent = true;
            Action::Send
        }
        0 if *home_sent => {
            *home_sent = false;
            Action::Send
        }
        _ if *home_sent => Action::Send,
        _ => Action::Drop,
    }
}

impl Remote {
    fn open(device: &Device) -> io::Result<Self> {
        let source = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&device.node)?;
        let copy = Arc::new(copy_of(&source, &device.name)?);
        Ok(Self { name: device.name.clone(), source, copy, grabbed: false, since: Instant::now(), home_sent: false, home_down: None })
    }

    fn forward(&mut self, active: &AtomicBool, requests: &Sender<Request>) -> io::Result<()> {
        let mut events = [EMPTY; 32];
        loop {
            // SAFETY: the buffer is valid for its full size.
            let read = unsafe { libc::read(self.source.as_raw_fd(), events.as_mut_ptr().cast(), size_of::<[libc::input_event; 32]>()) };
            if read < 0 {
                let e = io::Error::last_os_error();
                return if e.kind() == io::ErrorKind::WouldBlock { Ok(()) } else { Err(e) };
            }
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let count = read as usize / size_of::<libc::input_event>();
            let mut out = Vec::with_capacity(count);
            for event in &events[..count] {
                if event.type_ == EV_KEY && event.code == HOME && event.value == 0 {
                    self.home_down = None;
                }
                match action(event.type_, event.code, event.value, active.load(Ordering::Relaxed), &mut self.home_sent) {
                    Action::Send => out.push(*event),
                    Action::Drop => {}
                    Action::Open => {
                        self.home_down = Some(Instant::now());
                        let _ = requests.send(Request { copy: self.copy.clone(), at: Instant::now(), escape: false });
                    }
                }
            }
            write_events(&self.copy, &out)?;
        }
    }
}

fn drain(source: &File) -> io::Result<()> {
    let mut events = [EMPTY; 32];
    loop {
        // SAFETY: the buffer is valid for its full size.
        let read = unsafe { libc::read(source.as_raw_fd(), events.as_mut_ptr().cast(), size_of_val(&events)) };
        if read < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::WouldBlock { Ok(()) } else { Err(e) };
        }
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

const EMPTY: libc::input_event = libc::input_event { time: libc::timeval { tv_sec: 0, tv_usec: 0 }, type_: 0, code: 0, value: 0 };

fn write_events(copy: &OwnedFd, events: &[libc::input_event]) -> io::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let size = size_of_val(events);
    // SAFETY: the slice is valid for its full size.
    let written = unsafe { libc::write(copy.as_raw_fd(), events.as_ptr().cast(), size) };
    if written as usize != size {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A press and a release of `code`.
fn press(copy: &OwnedFd, code: u16) -> io::Result<()> {
    let event = |type_, code, value| libc::input_event { type_, code, value, ..EMPTY };
    write_events(copy, &[event(EV_KEY, code, 1), event(EV_SYN, 0, 0), event(EV_KEY, code, 0), event(EV_SYN, 0, 0)])
}

const IOC_WRITE: c_ulong = 1;
const IOC_READ: c_ulong = 2;

const fn ioc(dir: c_ulong, kind: u8, nr: u8, size: usize) -> c_ulong {
    (dir << 30) | ((size as c_ulong) << 16) | ((kind as c_ulong) << 8) | nr as c_ulong
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn key_state(source: &File) -> io::Result<[u8; KEY_CNT / 8]> {
    let mut keys = [0u8; KEY_CNT / 8];
    // SAFETY: the buffer is valid for the size in the request.
    check(unsafe { libc::ioctl(source.as_raw_fd(), ioc(IOC_READ, b'E', 0x18, keys.len()) as _, keys.as_mut_ptr()) })?;
    Ok(keys)
}

fn keys_down(source: &File) -> io::Result<bool> {
    Ok(key_state(source)?.iter().any(|&b| b != 0))
}

fn key_down(source: &File, code: u16) -> io::Result<bool> {
    Ok(key_state(source)?[usize::from(code) / 8] & (1 << (code % 8)) != 0)
}

/// A uinput device with the name, the ID, the relative axes and the scan codes of `source`, and with all keys. The compositor reads a remote control by its name.
fn copy_of(source: &File, name: &str) -> io::Result<OwnedFd> {
    let copy: OwnedFd = OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open("/dev/uinput")?.into();
    let fd = copy.as_raw_fd();
    // SAFETY: an all-zero uinput_user_dev is valid.
    let mut setup: libc::uinput_user_dev = unsafe { std::mem::zeroed() };
    // SAFETY: the structure is valid for the write.
    check(unsafe { libc::ioctl(source.as_raw_fd(), ioc(IOC_READ, b'E', 0x02, size_of::<libc::input_id>()) as _, &mut setup.id) })?;
    for (to, from) in setup.name.iter_mut().zip(name.bytes().take(libc::UINPUT_MAX_NAME_SIZE - 1)) {
        *to = from as c_char;
    }
    let set = |nr: u8, value: c_int| {
        // SAFETY: the descriptor is open, and the argument is an integer.
        check(unsafe { libc::ioctl(fd, ioc(IOC_WRITE, b'U', nr, size_of::<c_int>()) as _, value) })
    };
    for kind in [EV_SYN, EV_KEY, EV_REL, EV_MSC] {
        set(100, kind.into())?;
    }
    for key in 1..KEY_CNT as c_int {
        set(101, key)?;
    }
    // The remote controls with a pointer move it with relative events, and they send the scan code of each key.
    for (kind, set_bit) in [(EV_REL, 102), (EV_MSC, 104)] {
        let mut bits = [0u8; 4];
        // SAFETY: the buffer is valid for the size in the request.
        check(unsafe { libc::ioctl(source.as_raw_fd(), ioc(IOC_READ, b'E', 0x20 + kind as u8, bits.len()) as _, bits.as_mut_ptr()) })?;
        for bit in (0..32).filter(|bit| bits[bit / 8] & (1 << (bit % 8)) != 0) {
            set(set_bit, bit as c_int)?;
        }
    }
    let phys = CString::new(COPY_PHYS).expect("no zero byte");
    // SAFETY: the string lives until the call ends.
    check(unsafe { libc::ioctl(fd, ioc(IOC_WRITE, b'U', 108, size_of::<*const c_char>()) as _, phys.as_ptr()) })?;
    // SAFETY: the structure is valid for the read.
    let written = unsafe { libc::write(fd, (&raw const setup).cast(), size_of::<libc::uinput_user_dev>()) };
    if written as usize != size_of::<libc::uinput_user_dev>() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is open, and the request has no argument.
    check(unsafe { libc::ioctl(fd, ioc(0, b'U', 1, 0) as _) })?;
    Ok(copy)
}

/// An input device in sysfs.
#[derive(Debug, Default)]
pub struct Device {
    pub node: PathBuf,
    pub name: String,
    pub phys: String,
    /// The words of `capabilities/key`, the highest first.
    pub keys: Vec<u64>,
}

impl Device {
    pub fn has_key(&self, code: u16) -> bool {
        // The kernel writes words of the size of a long, and the TV has 32-bit longs.
        let (word, bit) = (code as usize / 32, code % 32);
        self.keys.len() > word && self.keys[self.keys.len() - 1 - word] & (1 << bit) != 0
    }

    pub fn is_remote(&self) -> bool {
        self.phys != COPY_PHYS && self.has_key(HOME) && (self.phys.starts_with(REMOTE_PHYS) || REMOTES.contains(&self.name.as_str()))
    }
}

fn devices() -> Vec<Device> {
    let Ok(entries) = fs::read_dir("/sys/class/input") else { return Vec::new() };
    let read = |path: PathBuf| fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default();
    let mut found: Vec<Device> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .map(|e| {
            let device = e.path().join("device");
            Device {
                node: Path::new("/dev/input").join(e.file_name()),
                name: read(device.join("name")),
                phys: read(device.join("phys")),
                keys: read(device.join("capabilities/key")).split_whitespace().map(|w| u64::from_str_radix(w, 16).unwrap_or(0)).collect(),
            }
        })
        .collect();
    found.sort_by(|a, b| a.node.cmp(&b.node));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, phys: &str, keys: &str) -> Device {
        Device {
            node: "/dev/input/event1".into(),
            name: name.into(),
            phys: phys.into(),
            keys: keys.split_whitespace().map(|w| u64::from_str_radix(w, 16).unwrap()).collect(),
        }
    }

    #[test]
    fn reads_the_home_bit_from_32_bit_words() {
        assert!(device("", "", "80000000 0").has_key(HOME));
        assert!(!device("", "", "80000000").has_key(HOME));
        assert!(device("", "", "1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 80000000 0").has_key(HOME));
    }

    #[test]
    fn takes_only_remote_controls() {
        let home = "80000000 0";
        assert!(device("wt61p807 rc device", "wt61p807/rc", home).is_remote());
        assert!(device("Something", "wt61p807/rc_sc", home).is_remote());
        assert!(device("Smart Control 2016", "", home).is_remote());
        assert!(!device("Smart Control 2016", COPY_PHYS, home).is_remote());
        assert!(!device("Smart Control 2016", "", "0").is_remote());
        assert!(!device("virtual key device", "", home).is_remote());
        assert!(!device("USB Keyboard", "usb-1/input0", home).is_remote());
    }

    #[test]
    fn opens_home_only_while_active() {
        let mut sent = false;
        assert_eq!(action(EV_KEY, HOME, 1, true, &mut sent), Action::Open);
        assert_eq!(action(EV_KEY, HOME, 2, true, &mut sent), Action::Drop);
        assert_eq!(action(EV_KEY, HOME, 0, true, &mut sent), Action::Drop);
        assert_eq!(action(EV_KEY, 103, 1, true, &mut sent), Action::Send);
        assert_eq!(action(EV_SYN, 0, 0, true, &mut sent), Action::Send);
        assert_eq!(action(EV_MSC, 4, 0, true, &mut sent), Action::Send);
        assert_eq!(action(EV_REL, 0, 3, true, &mut sent), Action::Send);
        assert_eq!(action(17, 1, 1, true, &mut sent), Action::Drop);
    }

    #[test]
    fn keeps_a_sent_press_and_its_release_together() {
        let mut sent = false;
        assert_eq!(action(EV_KEY, HOME, 1, false, &mut sent), Action::Send);
        assert_eq!(action(EV_KEY, HOME, 2, true, &mut sent), Action::Send);
        assert_eq!(action(EV_KEY, HOME, 0, true, &mut sent), Action::Send);
        assert!(!sent);
        assert_eq!(action(EV_KEY, HOME, 1, true, &mut sent), Action::Open);
        assert_eq!(action(EV_KEY, HOME, 0, false, &mut sent), Action::Drop);
    }
}
