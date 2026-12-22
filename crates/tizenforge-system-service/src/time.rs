//! Sets the clock of the TV. The kernel starts it at 1970, and Samsung sets it only after an answer from its own server.
use crate::files::write_atomic;
use std::fs::{self, File};
use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tizenforge_app::{Application, Event};
use tizenforge_system::Vconf;
use tizenforge_system_install::Places;
use tizenforge_system_protocol::{MAX_TIME_SERVERS, TimeSync, valid_time_server};

/// The NTP servers, one on each line. The owner service writes it. With an empty file, no server corrects the clock.
const SERVERS: &str = "time-servers";
/// The server without a saved list.
const DEFAULT: &str = "pool.ntp.org";
/// The result of the last synchronization. This service writes it.
const LAST: &str = "time-sync";

/// 2026-01-01. This service did not exist earlier, so an earlier time is wrong.
const OLDEST: f64 = 1_767_225_600.0;
/// The C library of the TV counts seconds in 32 bits.
const NEWEST: f64 = i32::MAX as f64;

const RTC: &str = "/dev/rtc0";
const RTC_RD_TIME: u32 = 0x8024_7009;
const RTC_SET_TIME: u32 = 0x4024_700A;
/// The seconds from 1900 to 1970.
const NTP_EPOCH: f64 = 2_208_988_800.0;

const REPLY: Duration = Duration::from_secs(2);
/// WiFi connects some seconds after the start of this service.
const FIRST: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(60);
const FAST_TRIES: u32 = 60;
/// The owner service starts this worker again after this time.
pub const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// A step is visible to a video player, so a smaller error goes away slowly.
const STEP: f64 = 1.0;

/// The data folder of the owner service. A root app has another one.
fn folder(package: &str) -> PathBuf {
    Places::tv(package).data.join(package).join("data")
}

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
fn save_last(dir: &Path, sync: &TimeSync, written: &mut Option<TimeSync>) {
    let same = |w: &TimeSync| w.server == sync.server && w.result == sync.result;
    if sync.result.is_err() && written.as_ref().is_some_and(same) {
        return;
    }
    match write_atomic(&dir.join(LAST), &sync.to_text()) {
        Ok(()) => *written = Some(sync.clone()),
        Err(e) => log::warn!("system-time: cannot save the result: {e}"),
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64())
}

fn plausible(time: f64) -> bool {
    (OLDEST..NEWEST).contains(&time)
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// The smoke package must not change the clock of the TV.
fn simulated() -> bool {
    option_env!("TF_SYSTEM_CHECK").is_some()
}

// The kernel uses `rtc_time`, which has the same layout as the first nine fields of `tm`.
fn read_rtc() -> io::Result<f64> {
    let rtc = File::open(RTC)?;
    // SAFETY: zero is a valid value for each field.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: the kernel writes an rtc_time, which is smaller than tm.
    check(unsafe { libc::ioctl(rtc.as_raw_fd(), RTC_RD_TIME as _, &mut time) })?;
    // SAFETY: the pointer is valid for the call.
    Ok(unsafe { libc::timegm(&mut time) } as f64)
}

fn write_rtc(seconds: libc::time_t) -> io::Result<()> {
    let rtc = File::open(RTC)?;
    // SAFETY: zero is a valid value for each field.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    if unsafe { libc::gmtime_r(&seconds, &mut time) }.is_null() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: the kernel reads an rtc_time, which is smaller than tm.
    check(unsafe { libc::ioctl(rtc.as_raw_fd(), RTC_SET_TIME as _, &time) })
}

/// The hardware clock has whole seconds, so its error is known to half a second only.
fn rtc_error(rtc: f64, now: f64) -> f64 {
    rtc + 0.5 - now
}

/// Writes the system time to the hardware clock and logs how far that clock was off.
fn store() -> io::Result<()> {
    let error = read_rtc().map(|rtc| rtc_error(rtc, now()));
    if let Ok(error) = error {
        log::info!("system-time: the hardware clock is off by {error:+.1} s");
        if error.abs() <= 1.0 {
            return Ok(());
        }
    }
    if simulated() {
        return Ok(());
    }
    // The write takes whole seconds, so it waits for the start of the next one.
    std::thread::sleep(Duration::from_secs_f64(1.0 - now().fract()));
    write_rtc(now() as libc::time_t)?;
    log::info!("system-time: the hardware clock has the new time");
    Ok(())
}

/// The seconds and the microseconds of an offset. The kernel wants positive microseconds, also in a negative offset.
fn split(offset: f64) -> (f64, f64) {
    let micros = (offset * 1e6).round();
    let seconds = (micros / 1e6).floor();
    (seconds, micros - seconds * 1e6)
}

/// The kernel of the TV permits `settimeofday` only to some Samsung programs, and only forward.
fn step(offset: f64) -> io::Result<()> {
    let (seconds, micros) = split(offset);
    // SAFETY: zero is a valid value for each field.
    let mut change: libc::timex = unsafe { std::mem::zeroed() };
    change.modes = libc::ADJ_SETOFFSET;
    change.time.tv_sec = seconds as libc::time_t;
    change.time.tv_usec = micros as libc::suseconds_t;
    // SAFETY: the pointer is valid for the call.
    check(unsafe { libc::adjtimex(&mut change) })
}

fn slew(offset: f64) -> io::Result<()> {
    let value = libc::timeval { tv_sec: 0, tv_usec: (offset * 1e6) as libc::suseconds_t };
    // SAFETY: the pointer is valid for the call, and a null old value is allowed.
    check(unsafe { libc::adjtime(&value, std::ptr::null_mut()) })
}

/// Tells the programs of the TV that the clock is correct, as `vd-net-config` does after an answer from Samsung.
/// With `set_time` at 1, `vd-net-config` sends no request. `change` is the size of the step in seconds.
fn announce(change: Option<f64>) {
    let report = |what: &str, result: Result<(), String>| {
        if let Err(e) = result {
            log::warn!("system-time: {what}: {e}");
        }
    };
    if let Some(change) = change {
        let result = Vconf::set("db/system/timechange_external", change.trunc());
        report("timechange_external", result.map_err(|e| e.to_string()));
    }
    let result = Vconf::set("memory/menu/network/set_time", 1);
    report("set_time", result.map_err(|e| e.to_string()));
    report("time_done", File::options().append(true).create(true).open("/tmp/time_done").map(drop).map_err(|e| e.to_string()));
}

/// The offset of this clock from the server, and the time of the round trip.
#[derive(Debug, PartialEq)]
struct Sample {
    offset: f64,
    delay: f64,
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

fn ask(server: &str) -> Result<Sample, String> {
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

/// Stops after the first server with a good answer.
fn synchronize(servers: &[String], log_errors: bool) -> TimeSync {
    let outcome = |server: &str, result| TimeSync { at: now() as u64, server: server.into(), result };
    let mut failure = outcome("", Err("no server".into()));
    for server in servers {
        let sample = match ask(server) {
            Ok(sample) => sample,
            Err(e) => {
                if log_errors {
                    log::warn!("system-time: {server}: {e}");
                }
                failure = outcome(server, Err(e));
                continue;
            }
        };
        let Sample { offset, delay } = sample;
        log::info!("system-time: {server} differs by {offset:+.3} s, round trip {delay:.3} s");
        let changed = offset.abs() >= STEP;
        if !simulated() {
            let result = if changed { step(offset) } else { slew(offset) };
            if let Err(e) = result {
                log::warn!("system-time: cannot set the clock: {e}");
                return outcome(server, Err(format!("cannot set the clock: {e}")));
            }
            announce(changed.then_some(offset));
        }
        if let Err(e) = store() {
            log::warn!("system-time: cannot use the hardware clock: {e}");
        }
        return outcome(server, Ok((offset * 1000.0).round() as i64));
    }
    failure
}

/// Sets the clock before the network works.
fn start_from_rtc() {
    let start = now();
    if plausible(start) {
        return;
    }
    match read_rtc() {
        Ok(rtc) if plausible(rtc) && simulated() => {}
        Ok(rtc) if plausible(rtc) => match step(rtc - start) {
            Ok(()) => {
                log::info!("system-time: the clock has the time of the hardware clock");
                announce(Some(rtc - start));
            }
            Err(e) => log::warn!("system-time: cannot set the clock: {e}"),
        },
        Ok(rtc) => log::warn!("system-time: the hardware clock has the wrong time {rtc}"),
        Err(e) => log::warn!("system-time: cannot read the hardware clock: {e}"),
    }
}

/// This clock also counts while the TV sleeps. `Instant` does not.
pub fn since_boot() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is valid for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Without servers the service changes nothing.
fn no_servers(servers: &[String]) -> bool {
    if servers.is_empty() {
        log::info!("system-time: no servers, so nothing corrects the clock");
    }
    servers.is_empty()
}

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let dir = folder(app.package_id());
    let mut servers = servers(&dir);
    if no_servers(&servers) {
        return Ok(());
    }
    start_from_rtc();
    let mut written = None;
    let mut failures = 0;
    let mut due = since_boot();
    while !app.stopped() {
        let time = since_boot();
        if time >= due {
            // The first errors only show that WiFi does not work yet.
            let sync = synchronize(&servers, failures == FAST_TRIES);
            save_last(&dir, &sync, &mut written);
            if sync.result.is_ok() {
                return Ok(());
            }
            failures += 1;
            due = since_boot() + if failures < FAST_TRIES { FIRST } else { RETRY };
        }
        // A wait does not count the sleep of the TV, so a long one would end too late.
        let pause = due.saturating_sub(since_boot()).min(RETRY);
        for event in app.wait(pause)? {
            match event {
                Event::Terminate => return Ok(()),
                // The owner service saved a new list.
                Event::AppControl(control) if control.caller_application_id() == Some(app.package_id()) => {
                    servers = self::servers(&dir);
                    if no_servers(&servers) {
                        return Ok(());
                    }
                    (failures, due, written) = (0, since_boot(), None);
                }
                _ => {}
            }
        }
    }
    Ok(())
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

    #[test]
    fn an_offset_has_positive_microseconds() {
        assert_eq!(split(20.25), (20.0, 250_000.0));
        assert_eq!(split(-1.25), (-2.0, 750_000.0));
        assert_eq!(split(-3.0), (-3.0, 0.0));
        assert_eq!(split(0.999_999_9), (1.0, 0.0));
    }

    #[test]
    fn the_hardware_clock_is_correct_within_its_second() {
        for part in [0.0, 0.5, 0.99] {
            assert!(rtc_error(100.0, 100.0 + part).abs() <= 1.0);
        }
        assert!(rtc_error(100.0, 102.0).abs() > 1.0);
        assert!(rtc_error(102.0, 100.0).abs() > 1.0);
    }
}
