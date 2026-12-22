use crate::wire::{Reader, Writer, read_frame, write_frame};
use crate::{Decrypted, InitData, Key, KeyStatus, Packet, address, answer, code, request};
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The longest time for one reply. A license needs the most time.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// The content decryption module makes the first message after the reply to `generate`.
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// A code of [`crate::code`] or of the content decryption module.
    Refused(i32),
}

impl Error {
    pub fn code(&self) -> i32 {
        match self {
            Error::Io(_) => code::UNAVAILABLE,
            Error::Refused(code) => *code,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Refused(code) => write!(f, "the DRM service gives the code {code}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

fn malformed() -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, "wrong reply"))
}

/// A change of a session. The listener gets it on a thread of the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The session needs a message to the license server, for example a renewal. `key_request` gives the message.
    MessageNeeded,
    KeysChanged,
    /// The service ended the connection. The session gives only errors.
    Lost,
}

/// A message for the license server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRequest {
    /// 0 is a request, 1 is a renewal and 2 is a release.
    pub kind: u8,
    pub data: Vec<u8>,
}

/// The HDCP levels of the TV in the words of the module, for example `HDCP-2.2`, `Unprotected` or `Disconnected`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hdcp {
    pub connected: String,
    pub max: String,
}

#[derive(Default)]
struct State {
    reply: Option<(i32, Vec<u8>)>,
    messages: VecDeque<KeyRequest>,
    /// A call waits for a message, so the listener gets no event for it.
    expects_message: bool,
    lost: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Waits until `take` gives a value.
    fn wait<T>(&self, limit: Duration, mut take: impl FnMut(&mut State) -> Option<T>) -> Result<T, Error> {
        let end = Instant::now() + limit;
        let mut state = lock(&self.state);
        loop {
            if let Some(value) = take(&mut state) {
                return Ok(value);
            }
            if state.lost {
                return Err(io::Error::from(io::ErrorKind::ConnectionAborted).into());
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// Tells if the TV has a key system. It gives an error when the service does not run.
pub fn supported(prefix: &str, key_system: &str) -> Result<bool, Error> {
    let session = Session::connect(prefix, |_| {})?;
    match session.call(request::SUPPORTED, key_system.as_bytes()) {
        Ok(_) => Ok(true),
        Err(Error::Refused(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// One DRM session. Any thread can call it. The drop closes it.
pub struct Session {
    socket: Mutex<UnixStream>,
    shared: Arc<Shared>,
    /// The init data and the first message of the session.
    first: Mutex<Option<(Vec<u8>, KeyRequest)>>,
}

impl Session {
    fn connect(prefix: &str, listener: impl Fn(Event) + Send + 'static) -> Result<Session, Error> {
        let socket = UnixStream::connect_addr(&address(prefix)?)?;
        socket.set_write_timeout(Some(REPLY_TIMEOUT))?;
        let mut input = socket.try_clone()?;
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        std::thread::Builder::new().name("drm-client".into()).spawn(move || {
            let _ = receive(&mut input, &state, &listener);
            let _ = input.shutdown(Shutdown::Both);
            lock(&state.state).lost = true;
            state.changed.notify_all();
            listener(Event::Lost);
        })?;
        Ok(Session { socket: Mutex::new(socket), shared, first: Mutex::new(None) })
    }

    /// The listener must not call the session or wait for a thread that does.
    pub fn open(prefix: &str, key_system: &str, listener: impl Fn(Event) + Send + 'static) -> Result<Session, Error> {
        let session = Session::connect(prefix, listener)?;
        session.call(request::OPEN, key_system.as_bytes())?;
        Ok(session)
    }

    /// One call has one reply, so the lock stays until the reply.
    fn call(&self, kind: u8, payload: &[u8]) -> Result<Vec<u8>, Error> {
        let mut socket = lock(&self.socket);
        let result = write_frame(&mut *socket, kind, payload)
            .map_err(Error::from)
            .and_then(|()| self.shared.wait(REPLY_TIMEOUT, |state| state.reply.take()));
        match result {
            Ok((code::OK, payload)) => Ok(payload),
            Ok((code, _)) => Err(Error::Refused(code)),
            Err(e) => {
                // A late reply would answer the next call.
                let _ = socket.shutdown(Shutdown::Both);
                Err(e)
            }
        }
    }

    /// Sets the certificate of the license server, which encrypts the data about the TV in the requests.
    pub fn set_certificate(&self, certificate: &[u8]) -> Result<(), Error> {
        self.call(request::CERTIFICATE, certificate).map(drop)
    }

    /// Gives the message for the license server. After `Event::MessageNeeded` it gives the new message. The same init data
    /// gives the same message again.
    pub fn key_request(&self, kind: InitData, data: &[u8]) -> Result<KeyRequest, Error> {
        let mut first = lock(&self.first);
        if let Some(message) = lock(&self.shared.state).messages.pop_front() {
            return Ok(message);
        }
        if let Some((old, message)) = &*first
            && (data.is_empty() || old == data)
        {
            return Ok(message.clone());
        }
        lock(&self.shared.state).expects_message = true;
        let mut payload = Writer::with_capacity(data.len() + 1);
        payload.u8(kind as u8).raw(data);
        let message = self
            .call(request::GENERATE, &payload.finish())
            .and_then(|_| self.shared.wait(MESSAGE_TIMEOUT, |state| state.messages.pop_front()));
        lock(&self.shared.state).expects_message = false;
        let message = message?;
        *first = Some((data.to_vec(), message.clone()));
        Ok(message)
    }

    /// Gives the answer of the license server to the session.
    pub fn update(&self, response: &[u8]) -> Result<(), Error> {
        self.call(request::UPDATE, response).map(drop)
    }

    pub fn keys(&self) -> Result<Vec<Key>, Error> {
        let payload = self.call(request::KEYS, &[])?;
        decode_keys(&payload).ok_or_else(malformed)
    }

    /// Asks the module for the HDCP levels. A license server can require a level.
    pub fn hdcp(&self) -> Result<Hdcp, Error> {
        let payload = self.call(request::HDCP, &[])?;
        let mut reader = Reader::new(&payload);
        let mut text = || Some(String::from_utf8_lossy(reader.bytes()?).into_owned());
        let (Some(connected), Some(max)) = (text(), text()) else {
            return Err(malformed());
        };
        Ok(Hdcp { connected, max })
    }

    /// Decrypts a packet into the TrustZone. The caller must give the result to a player or free it.
    pub fn decrypt(&self, packet: &Packet<'_>) -> Result<Decrypted, Error> {
        let payload = self.call(request::DECRYPT, &packet.encode())?;
        let mut reader = Reader::new(&payload);
        let (Some(handle), Some(size)) = (reader.u32(), reader.u32()) else {
            return Err(malformed());
        };
        Ok(Decrypted { handle, size })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = lock(&self.socket).shutdown(Shutdown::Both);
    }
}

fn decode_keys(payload: &[u8]) -> Option<Vec<Key>> {
    let mut reader = Reader::new(payload);
    (0..reader.u32()?).map(|_| Some(Key { id: reader.bytes()?.to_vec(), status: KeyStatus::from_raw(reader.u8()?) })).collect()
}

fn receive(input: &mut UnixStream, shared: &Shared, listener: &impl Fn(Event)) -> io::Result<()> {
    let mut payload = Vec::new();
    while let Some(kind) = read_frame(input, &mut payload)? {
        let mut reader = Reader::new(&payload);
        match kind {
            answer::REPLY => {
                let code = reader.u32().ok_or(io::ErrorKind::InvalidData)? as i32;
                lock(&shared.state).reply = Some((code, reader.rest().to_vec()));
                shared.changed.notify_all();
            }
            answer::MESSAGE => {
                let kind = reader.u8().ok_or(io::ErrorKind::InvalidData)?;
                let mut state = lock(&shared.state);
                state.messages.push_back(KeyRequest { kind, data: reader.rest().to_vec() });
                let expected = std::mem::take(&mut state.expects_message);
                drop(state);
                shared.changed.notify_all();
                if !expected {
                    listener(Event::MessageNeeded);
                }
            }
            answer::KEYS_CHANGED => listener(Event::KeysChanged),
            _ => {}
        }
    }
    Ok(())
}
