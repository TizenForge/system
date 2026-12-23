//! The time servers, the last result and the question to a server. Each user can do this, and only root can set the clock.
use crate::files::write_atomic;
use std::fs::{self, File};
use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tizenforge_system_protocol::{MAX_TIME_SERVERS, TimeSync, valid_time_server};

/// The NTP servers, one on each line. The owner service writes it. With an empty file, no server corrects the clock.
const SERVERS: &str = "time-servers";
/// The server without a saved list.
const DEFAULT: &str = "pool.ntp.org";
/// The result of the last synchronization. The clock worker writes it.
const LAST: &str = "time-sync";

/// 2026-01-01. This service did not exist earlier, so an earlier time is wrong.
const OLDEST: f64 = 1_767_225_600.0;
/// The C library of the TV counts seconds in 32 bits.
const NEWEST: f64 = i32::MAX as f64;

/// The seconds from 1900 to 1970.
const NTP_EPOCH: f64 = 2_208_988_800.0;

const REPLY: Duration = Duration::from_secs(2);
/// The owner service starts this worker again after this time.
pub const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// The saved list, or the default. A line that is not valid does not count.
pub fn servers(dir: &Path) -> Vec<String> {
    let text = match fs::read_to_string(dir.join(SERVERS)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT.into(),
        text => text.unwrap_or_default(),
    };
    text.lines().map(str::trim).filter(|line| valid_time_server(line)).take(MAX_TIME_SERVERS).map(Into::into).collect()
}

/// Saves a new list. The result of the previous list does not apply to it.
pub fn save_servers(dir: &Path, servers: &[String]) -> io::Result<()> {
    write_atomic(&dir.join(SERVERS), &servers.join("\n"))?;
    match fs::remove_file(dir.join(LAST)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn last(dir: &Path) -> Option<TimeSync> {
    TimeSync::from_text(&fs::read_to_string(dir.join(LAST)).ok()?)
}

/// The same error again is not written, because the flash memory wears out.
pub fn save_last(dir: &Path, sync: &TimeSync, written: &mut Option<TimeSync>) {
    let same = |w: &TimeSync| w.server == sync.server && w.result == sync.result;
    if sync.result.is_err() && written.as_ref().is_some_and(same) {
        return;
    }
    match write_atomic(&dir.join(LAST), &sync.to_text()) {
        Ok(()) => *written = Some(sync.clone()),
        Err(e) => log::warn!("system-time: cannot save the result: {e}"),
    }
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64())
}

pub fn plausible(time: f64) -> bool {
    (OLDEST..NEWEST).contains(&time)
}

/// The offset of this clock from the server, and the time of the round trip.
#[derive(Debug, PartialEq)]
pub struct Sample {
    pub offset: f64,
    pub delay: f64,
}

/// `nonce` is the send time in the request. The server returns it, so an old or a false answer does not count.
fn parse(reply: &[u8], nonce: &[u8; 8], sent: f64, received: f64) -> Result<Sample, &'static str> {
    let stamp = |at: usize| -> f64 {
        let word = |at: usize| u32::from_be_bytes(reply[at..at + 4].try_into().unwrap()) as f64;
        let seconds = word(at);
        // The seconds of NTP start at zero again in 2036.
        let era = if seconds < NTP_EPOCH { 4_294_967_296.0 } else { 0.0 };
        seconds + era - NTP_EPOCH + word(at + 4) / 4_294_967_296.0
    };
    if reply.len() < 48 || reply[0] & 7 != 4 || reply[24..32] != *nonce {
        return Err("not an answer to this request");
    }
    if reply[0] >> 6 == 3 || !(1..16).contains(&reply[1]) {
        return Err("the server has no correct time");
    }
    // An empty time stamp would be a time in 2036.
    if reply[32..40] == [0; 8] || reply[40..48] == [0; 8] {
        return Err("the server sent no time");
    }
    let (arrived, left) = (stamp(32), stamp(40));
    if !plausible(arrived) || !plausible(left) {
        return Err("the time of the server is not plausible");
    }
    Ok(Sample { offset: ((arrived - sent) + (left - received)) / 2.0, delay: (received - sent) - (left - arrived) })
}

pub fn ask(server: &str) -> Result<Sample, String> {
    let text = |e: io::Error| e.to_string();
    let address = (server, 123).to_socket_addrs().map_err(text)?.next().ok_or("no address")?;
    let any = if address.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let socket = UdpSocket::bind(any).map_err(text)?;
    socket.set_read_timeout(Some(REPLY)).map_err(text)?;
    socket.connect(address).map_err(text)?;
    let mut nonce = [0; 8];
    io::Read::read_exact(&mut File::open("/dev/urandom").map_err(text)?, &mut nonce).map_err(text)?;
    let mut request = [0; 48];
    // Version 4, client.
    request[0] = 0x23;
    request[40..].copy_from_slice(&nonce);
    let sent = now();
    socket.send(&request).map_err(text)?;
    let mut reply = [0; 512];
    let size = socket.recv(&mut reply).map_err(text)?;
    parse(&reply[..size], &nonce, sent, now()).map_err(Into::into)
}

/// This clock also counts while the TV sleeps. `Instant` does not.
pub fn since_boot() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is valid for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    const SENT: f64 = 1_797_785_000.0;

    /// An answer from a server whose clock is `ahead` seconds before this one, 0.1 s after the request.
    fn reply(ahead: f64) -> Vec<u8> {
        let mut data = vec![0; 48];
        data[0] = 0x24;
        data[1] = 3;
        data[24..32].copy_from_slice(&NONCE);
        for at in [32, 40] {
            let time = SENT + 0.1 + ahead + NTP_EPOCH;
            data[at..at + 4].copy_from_slice(&(time as u32).to_be_bytes());
            let part = (time.fract() * 4_294_967_296.0) as u32;
            data[at + 4..at + 8].copy_from_slice(&part.to_be_bytes());
        }
        data
    }

    #[test]
    fn the_list_round_trips_and_clears_the_last_result() {
        let dir = std::env::temp_dir().join(format!("tf-time-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(servers(&dir), [DEFAULT]);
        assert_eq!(last(&dir), None);
        let list = vec!["192.0.2.1".to_string(), "2001:db8::1".into(), "time.example.com".into()];
        save_servers(&dir, &list).unwrap();
        assert_eq!(servers(&dir), list);

        let mut written = None;
        let failed = TimeSync { at: 10, server: "time.example.com".into(), result: Err("timed out".into()) };
        save_last(&dir, &failed, &mut written);
        assert_eq!(last(&dir), Some(failed.clone()));
        // The same error later keeps the time of the first one.
        save_last(&dir, &TimeSync { at: 20, ..failed.clone() }, &mut written);
        assert_eq!(last(&dir), Some(failed));
        let good = TimeSync { at: 30, server: "192.0.2.1".into(), result: Ok(-1250) };
        save_last(&dir, &good, &mut written);
        assert_eq!(last(&dir), Some(good));

        save_servers(&dir, &[]).unwrap();
        assert!(servers(&dir).is_empty());
        assert_eq!(last(&dir), None);
        fs::write(dir.join(SERVERS), "192.0.2.1\nnot valid\n\n192.0.2.2:123\nexample.com\n").unwrap();
        assert_eq!(servers(&dir), ["192.0.2.1", "example.com"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_answer_gives_the_offset() {
        let sample = parse(&reply(25.0), &NONCE, SENT, SENT + 0.2).unwrap();
        assert!((sample.offset - 25.0).abs() < 1e-3, "{sample:?}");
        assert!((sample.delay - 0.2).abs() < 1e-3, "{sample:?}");
    }

    #[test]
    fn a_clock_in_1970_gets_the_correct_time() {
        let sample = parse(&reply(0.0), &NONCE, 40.0, 40.2).unwrap();
        assert!((sample.offset - (SENT - 40.0)).abs() < 1e-3, "{sample:?}");
    }

    #[test]
    fn a_bad_answer_does_not_count() {
        let refused = |change: fn(&mut Vec<u8>)| {
            let mut data = reply(0.0);
            change(&mut data);
            parse(&data, &NONCE, SENT, SENT + 0.2).is_err()
        };
        assert!(!refused(|_| {}));
        assert!(refused(|data| data.truncate(47)));
        assert!(refused(Vec::clear));
        // Another nonce, a client packet, a server without a source, and an unsynchronized server.
        assert!(refused(|data| data[24] = 9));
        assert!(refused(|data| data[0] = 0x23));
        assert!(refused(|data| data[1] = 0));
        assert!(refused(|data| data[0] |= 0xC0));
        assert!(refused(|data| data[32..48].fill(0)));
    }
}
