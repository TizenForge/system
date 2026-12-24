//! The DRM service of the Android apps. The content decryption modules of the TV need the rights of a system process, so
//! this service calls them. The protocol is in `tizenforge-system-drm`.
mod cdm;

use crate::reap::PACKAGE_LABEL;
use cdm::{Cdm, Sink};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tizenforge_app::{Application, Event};
use tizenforge_system_drm::{Packet, Writer, address, answer, code, read_frame, request, write_frame};
use tizenforge_system_install::{Places, is_wrapper};

/// Each session uses memory of the TrustZone.
const MAX_SESSIONS: usize = 16;
/// A client that does not read loses its session.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// The previous instance can still have the address for a short time.
const BIND: Duration = Duration::from_secs(10);
/// A client starts the service again, so it need not wait for the next one.
const IDLE: Duration = Duration::from_secs(10 * 60);

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let prefix = crate::system(app).strip_suffix(".system").ok_or("expected <prefix>.system")?;
    // SAFETY: a lost client must give a write error, not a signal.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let clients = Clients { prefix: format!("{prefix}."), apps: Places::tv(crate::system(app)).apps };
    loop {
        let listener = Arc::new(bind(prefix)?);
        let acceptor = {
            let (listener, clients) = (listener.clone(), clients.clone());
            std::thread::Builder::new().name("drm-accept".into()).spawn(move || accept(&listener, &clients))?
        };
        log::info!("system-drm: ready");
        if !wait_until_idle(app)? {
            return Ok(());
        }
        refuse(&listener)?;
        let _ = acceptor.join();
        // A client can connect just before the shutdown, and its session must stay.
        if SESSIONS.load(Ordering::Relaxed) == 0 {
            log::info!("system-drm: no client for {IDLE:?}");
            return Ok(());
        }
    }
}

/// Gives false when the TV ends the service.
fn wait_until_idle(app: &Application) -> tizenforge_app::Result<bool> {
    let mut last = (ACCEPTED.load(Ordering::Relaxed), Instant::now());
    while last.1.elapsed() < IDLE {
        let events = app.wait(Duration::from_secs(60))?;
        if app.stopped() || events.iter().any(|event| matches!(event, Event::Terminate)) {
            return Ok(false);
        }
        let accepted = ACCEPTED.load(Ordering::Relaxed);
        if SESSIONS.load(Ordering::Relaxed) > 0 || accepted != last.0 {
            last = (accepted, Instant::now());
        }
    }
    Ok(true)
}

/// New clients get `ConnectionRefused`, and `accept` gives the clients that are already in the queue and then an error.
fn refuse(listener: &UnixListener) -> io::Result<()> {
    // SAFETY: the descriptor is valid.
    if unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RDWR) } < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn bind(prefix: &str) -> io::Result<UnixListener> {
    let end = Instant::now() + BIND;
    loop {
        match UnixListener::bind_addr(&address(prefix)?) {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

static SESSIONS: AtomicUsize = AtomicUsize::new(0);
/// All sessions since the start. A short one can end between two checks.
static ACCEPTED: AtomicUsize = AtomicUsize::new(0);

struct Slot;

impl Slot {
    fn take() -> Option<Slot> {
        SESSIONS.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| (count < MAX_SESSIONS).then_some(count + 1)).ok().map(|_| Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        SESSIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The packages of TizenForge and the Android apps. An Android app has the package ID of its APK.
#[derive(Clone)]
struct Clients {
    prefix: String,
    apps: PathBuf,
}

impl Clients {
    fn contain(&self, label: &str) -> bool {
        label.strip_prefix(PACKAGE_LABEL).is_some_and(|id| id.starts_with(&self.prefix) || is_wrapper(&self.apps, id))
    }
}

fn accept(listener: &UnixListener, clients: &Clients) {
    for socket in listener.incoming() {
        let socket = match socket {
            Ok(socket) => socket,
            // `refuse` ends the listener.
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => return,
            Err(e) => {
                log::warn!("system-drm: accept: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        match peer_label(&socket) {
            Ok(peer) if clients.contain(&peer) => {}
            peer => {
                log::warn!("system-drm: refused {peer:?}");
                continue;
            }
        }
        let Some(slot) = Slot::take() else {
            log::warn!("system-drm: too many sessions");
            continue;
        };
        ACCEPTED.fetch_add(1, Ordering::Relaxed);
        let started = std::thread::Builder::new().name("drm-session".into()).spawn(move || {
            let _slot = slot;
            if let Err(e) = serve(socket) {
                log::warn!("system-drm: session: {e}");
            }
        });
        if let Err(e) = started {
            log::warn!("system-drm: {e}");
        }
    }
}

/// The Smack label of the client. The kernel gives it, so the client cannot change it.
fn peer_label(socket: &UnixStream) -> io::Result<String> {
    let mut label = [0u8; 256];
    let mut size = label.len() as libc::socklen_t;
    // SAFETY: the kernel writes at most `size` bytes.
    let code = unsafe { libc::getsockopt(socket.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERSEC, label.as_mut_ptr().cast(), &mut size) };
    if code != 0 {
        return Err(io::Error::last_os_error());
    }
    let label = label[..size as usize].split(|byte| *byte == 0).next();
    Ok(String::from_utf8_lossy(label.unwrap_or_default()).into_owned())
}

struct Output(Mutex<UnixStream>);

impl Output {
    fn send(&self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut socket = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        write_frame(&mut *socket, kind, payload).inspect_err(|_| {
            // The reader then ends the session.
            let _ = socket.shutdown(std::net::Shutdown::Both);
        })
    }

    fn reply(&self, result: Result<Vec<u8>, i32>) -> io::Result<()> {
        let mut out = Writer::default();
        match result {
            Ok(payload) => out.u32(code::OK as u32).raw(&payload),
            Err(code) => out.u32(code as u32),
        };
        self.send(answer::REPLY, &out.finish())
    }
}

impl Sink for Output {
    fn message(&self, kind: u8, data: &[u8]) {
        let mut out = Writer::with_capacity(data.len() + 1);
        out.u8(kind).raw(data);
        let _ = self.send(answer::MESSAGE, &out.finish());
    }

    fn keys_changed(&self) {
        let _ = self.send(answer::KEYS_CHANGED, &[]);
    }
}

fn serve(mut socket: UnixStream) -> io::Result<()> {
    socket.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let output = Arc::new(Output(Mutex::new(socket.try_clone()?)));
    let mut cdm = None;
    let mut payload = Vec::new();
    while let Some(kind) = read_frame(&mut socket, &mut payload)? {
        if kind == request::DECRYPT {
            let decrypted = cdm
                .as_ref()
                .zip(Packet::decode(&payload))
                .ok_or(code::BAD_REQUEST)
                .and_then(|(cdm, packet): (&Cdm, _)| cdm.decrypt(&packet));
            let reply = decrypted.map(|packet| {
                let mut out = Writer::default();
                out.u32(packet.handle).u32(packet.size);
                out.finish()
            });
            if let Err(e) = output.reply(reply) {
                if let Ok(packet) = decrypted {
                    cdm::release(packet);
                }
                return Err(e);
            }
        } else {
            let result = control(&mut cdm, &output, kind, &payload);
            if let Err(code) = result {
                log::warn!("system-drm: request {kind} gives {code}");
            }
            output.reply(result)?;
        }
    }
    Ok(())
}

fn control(cdm: &mut Option<Cdm>, output: &Arc<Output>, kind: u8, payload: &[u8]) -> Result<Vec<u8>, i32> {
    match (kind, cdm) {
        (request::SUPPORTED, _) => {
            if !cdm::supported(payload)? {
                return Err(code::UNAVAILABLE);
            }
        }
        (request::OPEN, cdm @ None) => *cdm = Some(Cdm::open(payload, output.clone())?),
        (request::CERTIFICATE, Some(cdm)) => cdm.set_certificate(payload)?,
        (request::GENERATE, Some(cdm)) => {
            let (kind, data) = payload.split_first().ok_or(code::BAD_REQUEST)?;
            cdm.generate(*kind, data)?;
        }
        (request::UPDATE, Some(cdm)) => cdm.update(payload)?,
        (request::KEYS, Some(cdm)) => {
            let keys = cdm.keys()?;
            let mut out = Writer::default();
            out.u32(keys.len() as u32);
            for key in keys {
                out.bytes(&key.id).u8(key.status as u8);
            }
            return Ok(out.finish());
        }
        (request::HDCP, Some(cdm)) => {
            let (connected, max) = cdm.hdcp()?;
            let mut out = Writer::default();
            out.bytes(&connected).bytes(&max);
            return Ok(out.finish());
        }
        _ => return Err(code::BAD_REQUEST),
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;

    #[test]
    fn an_ended_listener_refuses_clients_and_can_start_again() {
        let address = SocketAddr::from_abstract_name(format!("tf-drm-{}", std::process::id())).unwrap();
        for _ in 0..2 {
            // A program that another test starts has a copy of the old socket until its exec.
            let listener = (0..100).find_map(|_| {
                let listener = UnixListener::bind_addr(&address);
                listener.inspect_err(|_| std::thread::sleep(Duration::from_millis(10))).ok()
            });
            let listener = Arc::new(listener.unwrap());
            let acceptor = {
                let listener = listener.clone();
                std::thread::spawn(move || accept(&listener, &Clients { prefix: "no.such.prefix.".into(), apps: PathBuf::new() }))
            };
            assert!(UnixStream::connect_addr(&address).is_ok());
            refuse(&listener).unwrap();
            assert_eq!(UnixStream::connect_addr(&address).unwrap_err().kind(), io::ErrorKind::ConnectionRefused);
            acceptor.join().unwrap();
        }
    }

    #[test]
    fn android_apps_and_tizenforge_packages_are_clients() {
        let apps = std::env::temp_dir().join(format!("tf-drm-apps-{}", std::process::id()));
        for (id, file) in [("com.example.video", "com.example.video.apk"), ("com.example.tizen", "data.bin")] {
            let folder = apps.join(id).join("shared/res/app");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(file), "").unwrap();
        }
        let clients = Clients { prefix: "io.github.tizenforge.".into(), apps: apps.clone() };
        assert!(clients.contain("User::Pkg::com.example.video"));
        assert!(clients.contain("User::Pkg::io.github.tizenforge.atl"));
        assert!(!clients.contain("User::Pkg::com.example.tizen"));
        assert!(!clients.contain("User::Pkg::com.example.absent"));
        assert!(!clients.contain("com.example.video"));
        std::fs::remove_dir_all(apps).unwrap();
    }
}
