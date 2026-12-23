//! Sets the clock of the TV. The kernel starts it at 1970, and Samsung sets it only after an answer from its own server.
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;
use tizenforge_app::{Application, Event};
use tizenforge_system::Vconf;
use tizenforge_system_boot::clock::{CLOCK_FILE, now, plausible};
use tizenforge_system_core::clock::{self, Sample, ask, save_last, since_boot};
use tizenforge_system_core::{data, from_owner};
use tizenforge_system_protocol::TimeSync;

const RTC: &str = "/dev/rtc0";
const RTC_RD_TIME: u32 = 0x8024_7009;
const RTC_SET_TIME: u32 = 0x4024_700A;
/// WiFi connects some seconds after the start of this service.
const FIRST: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(60);
const FAST_TRIES: u32 = 60;
/// A step is visible to a video player, so a smaller error goes away slowly.
const STEP: f64 = 1.0;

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
fn store(dir: &Path) -> io::Result<()> {
    // The saved error is wrong after the write, and Startup must never use it with the new time.
    if !simulated() {
        match std::fs::remove_file(dir.join(CLOCK_FILE)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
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

/// Stops after the first server with a good answer.
fn synchronize(dir: &Path, servers: &[String], log_errors: bool) -> TimeSync {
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
        if let Err(e) = store(dir) {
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

/// Without servers the service changes nothing.
fn no_servers(servers: &[String]) -> bool {
    if servers.is_empty() {
        log::info!("system-time: no servers, so nothing corrects the clock");
    }
    servers.is_empty()
}

pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let dir = data(crate::system(app));
    let mut servers = clock::servers(&dir);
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
            let sync = synchronize(&dir, &servers, failures == FAST_TRIES);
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
                Event::AppControl(control) if from_owner(crate::system(app), control.caller_application_id()) => {
                    servers = clock::servers(&dir);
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
