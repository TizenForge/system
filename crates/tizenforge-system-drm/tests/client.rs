use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::time::Duration;
use tizenforge_system_drm::{
    Decrypted, Error, Event, InitData, KeyStatus, Packet, Session, Subsample, Writer, address, answer, code, key_system, read_frame,
    request, supported, write_frame,
};

fn reply(socket: &mut UnixStream, code: i32, payload: &[u8]) {
    let mut out = Writer::default();
    out.u32(code as u32).raw(payload);
    write_frame(socket, answer::REPLY, &out.finish()).unwrap();
}

fn message(socket: &mut UnixStream, kind: u8, data: &[u8]) {
    let mut out = Writer::default();
    out.u8(kind).raw(data);
    write_frame(socket, answer::MESSAGE, &out.finish()).unwrap();
}

/// Answers each connection as the service does.
fn serve(prefix: &str, connections: usize) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind_addr(&address(prefix).unwrap()).unwrap();
    std::thread::spawn(move || {
        for _ in 0..connections {
            let (mut socket, _) = listener.accept().unwrap();
            let mut payload = Vec::new();
            while let Some(kind) = read_frame(&mut socket, &mut payload).unwrap() {
                match kind {
                    request::SUPPORTED if payload == key_system::WIDEVINE.as_bytes() => reply(&mut socket, code::OK, &[]),
                    request::SUPPORTED => reply(&mut socket, 6, &[]),
                    request::OPEN => reply(&mut socket, code::OK, &[]),
                    request::GENERATE => {
                        // A real message can come before or after the reply.
                        message(&mut socket, 0, &payload);
                        reply(&mut socket, code::OK, &[]);
                    }
                    request::UPDATE => {
                        reply(&mut socket, code::OK, &[]);
                        write_frame(&mut socket, answer::KEYS_CHANGED, &[]).unwrap();
                        message(&mut socket, 1, b"renewal");
                    }
                    request::KEYS => {
                        let mut out = Writer::default();
                        out.u32(2).bytes(&[1; 16]).u8(0).bytes(&[2; 16]).u8(2);
                        reply(&mut socket, code::OK, &out.finish());
                    }
                    request::HDCP => {
                        let mut out = Writer::default();
                        out.bytes(b"Unprotected").bytes(b"HDCP-2.2");
                        reply(&mut socket, code::OK, &out.finish());
                    }
                    request::DECRYPT => {
                        let packet = Packet::decode(&payload).unwrap();
                        if packet.key_id == [1; 16] {
                            let mut out = Writer::default();
                            out.u32(77).u32(packet.data.len() as u32);
                            reply(&mut socket, code::OK, &out.finish());
                        } else {
                            reply(&mut socket, code::NO_KEY, &[]);
                        }
                    }
                    _ => return,
                }
            }
        }
    })
}

#[test]
fn a_session_gets_its_license_and_decrypts() {
    let prefix = format!("test.{}.session", std::process::id());
    let server = serve(&prefix, 1);
    let (sender, events) = mpsc::channel();
    let session = Session::open(&prefix, key_system::WIDEVINE, move |event| {
        let _ = sender.send(event);
    })
    .unwrap();

    let first = session.key_request(InitData::Cenc, b"pssh").unwrap();
    assert_eq!((first.kind, &first.data[..]), (0, &b"\0pssh"[..]));
    assert_eq!(session.key_request(InitData::Cenc, b"pssh").unwrap(), first);
    assert!(events.try_recv().is_err(), "the first message must give no event");

    session.update(b"license").unwrap();
    let wait = Duration::from_secs(60);
    assert_eq!(events.recv_timeout(wait), Ok(Event::KeysChanged));
    assert_eq!(events.recv_timeout(wait), Ok(Event::MessageNeeded));
    let renewal = session.key_request(InitData::Cenc, b"pssh").unwrap();
    assert_eq!((renewal.kind, &renewal.data[..]), (1, &b"renewal"[..]));

    let keys = session.keys().unwrap();
    assert_eq!(keys.iter().map(|key| key.status).collect::<Vec<_>>(), [KeyStatus::Usable, KeyStatus::OutputNotAllowed]);

    let hdcp = session.hdcp().unwrap();
    assert_eq!((&*hdcp.connected, &*hdcp.max), ("Unprotected", "HDCP-2.2"));

    let mut packet = Packet { key_id: [1; 16], iv: [0; 16], subsamples: vec![Subsample { clear: 1, encrypted: 2 }], data: &[0; 3] };
    assert_eq!(session.decrypt(&packet).unwrap(), Decrypted { handle: 77, size: 3 });
    packet.key_id = [3; 16];
    assert!(matches!(session.decrypt(&packet), Err(Error::Refused(code::NO_KEY))));

    drop(session);
    assert_eq!(events.recv_timeout(wait), Ok(Event::Lost));
    server.join().unwrap();
}

#[test]
fn a_lost_service_ends_the_calls() {
    let prefix = format!("test.{}.lost", std::process::id());
    let server = serve(&prefix, 1);
    let session = Session::open(&prefix, key_system::WIDEVINE, |_| {}).unwrap();
    // The server of the test ends the connection for a certificate.
    assert!(matches!(session.set_certificate(b"x"), Err(Error::Io(_))));
    server.join().unwrap();
    assert!(matches!(session.keys(), Err(Error::Io(_))));
}

#[test]
fn the_support_needs_the_service() {
    let prefix = format!("test.{}.support", std::process::id());
    assert!(supported(&prefix, key_system::WIDEVINE).is_err());
    let server = serve(&prefix, 2);
    assert!(supported(&prefix, key_system::WIDEVINE).unwrap());
    assert!(!supported(&prefix, "com.example.none").unwrap());
    server.join().unwrap();
}

/// A Tizen app has no Rust main function, so the default action of SIGPIPE ends it.
#[test]
fn a_write_to_a_lost_service_gives_an_error() {
    unsafe extern "C" {
        fn signal(number: i32, handler: usize) -> usize;
    }
    const SIGPIPE: i32 = 13;
    // SAFETY: 0 is the default action.
    unsafe { signal(SIGPIPE, 0) };
    let (mut socket, other) = UnixStream::pair().unwrap();
    drop(other);
    assert!(write_frame(&mut socket, request::KEYS, &[]).is_err());
}
