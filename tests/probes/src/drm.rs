//! Asks the DRM service for a license request. It needs no license server, so it decrypts nothing.
use std::time::Instant;
use tizenforge_system_drm::{Error, InitData, Packet, Session, Subsample, code, key_system, supported};

const PREFIX: &str = "org.tfprobe";

/// The `pssh` box of a public Widevine test stream.
const PSSH: &[u8] = b"\0\0\0\x44pssh\0\0\0\0\xed\xef\x8b\xa9\x79\xd6\x4a\xce\xa3\xc8\x27\xdc\xd5\x1d\x21\xed\0\0\0\x24\x08\x01\x12\x01\x35\x1a\x0dwidevine_test\"\x0a2015_tears*\x02SD";

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    for (name, expected) in
        [(key_system::WIDEVINE, true), (key_system::PLAYREADY, true), (key_system::CLEARKEY, true), ("com.example.none", false)]
    {
        let found = supported(PREFIX, name)?;
        log::info!("probe: {name}: {found}");
        if found != expected {
            return Err(format!("{name} has the wrong support").into());
        }
    }
    // Two sessions at the same time must not mix their messages.
    let open = || Session::open(PREFIX, key_system::WIDEVINE, |event| log::info!("probe: {event:?}"));
    let start = Instant::now();
    let sessions = [open()?, open()?];
    log::info!("probe: two sessions open in {:?}", start.elapsed());
    let start = Instant::now();
    let hdcp = sessions[0].hdcp()?;
    log::info!("probe: {hdcp:?} in {:?}", start.elapsed());
    for session in &sessions {
        let start = Instant::now();
        let message = session.key_request(InitData::Cenc, PSSH)?;
        log::info!("probe: message {} of {} bytes in {:?}", message.kind, message.data.len(), start.elapsed());
        if message.kind != 0 || message.data.is_empty() {
            return Err("wrong license request".into());
        }
        let packet = Packet { key_id: [0x30; 16], iv: [0; 16], subsamples: vec![Subsample { clear: 4, encrypted: 16 }], data: &[0; 20] };
        match session.decrypt(&packet) {
            Err(Error::Refused(code::NO_KEY)) => {}
            other => return Err(format!("a packet without a key gives {other:?}").into()),
        }
        log::info!("probe: keys {:?}", session.keys()?);
        if session.update(b"no license").is_ok() {
            return Err("the session took a wrong license".into());
        }
    }
    log::info!("probe: DRM passed");
    Ok(())
}
