//! The clock of the TV starts at 1970 after power on. The network time comes about 20 seconds later.
use std::path::Path;
use tizenforge_system_boot::clock::{Correction, estimate, hardware, now, plausible};

fn split(time: f64) -> (u32, u32) {
    let micros = (time * 1e6).round();
    let seconds = (micros / 1e6).floor();
    (seconds as u32, (micros - seconds * 1e6) as u32)
}

/// Sets the clock from the hardware clock and its saved error, at about 7 seconds after power on. `dir` is the data folder
/// of the package.
pub fn set_early(dir: &Path) {
    if plausible(now()) {
        return;
    }
    let saved = Correction::load(dir);
    let Some(time) = estimate(hardware(), saved) else {
        log::warn!("startup: the hardware clock has no correct time");
        return;
    };
    match set_by_samsung(time, now()) {
        Ok(()) if saved.is_some() => log::info!("startup: the clock has the corrected time of the hardware clock"),
        Ok(()) => log::info!("startup: the clock has the time of the hardware clock"),
        Err(e) => log::warn!("startup: vd-net-config cannot set the clock: {e}"),
    }
}

/// `vd-net-config` sets the clock to `time` plus the time since `asked`, as for an answer from Samsung.
/// It also sets `memory/menu/network/set_time`. The bus lets the user owner call it, without a privilege.
fn set_by_samsung(time: f64, asked: f64) -> Result<(), Box<dyn std::error::Error>> {
    use tizenforge_system::bus::{Argument, Service};
    const TIME: Service = Service { name: c"net.netvdconfig", path: c"/net/netvdconfig/time", interface: c"net.netvdconfig.time" };
    // The first pair is the local clock at the request, and the second pair is the time to set.
    let (a, b) = split(asked);
    let (c, d) = split(time);
    let arguments = [Argument::Uint(a), Argument::Uint(b), Argument::Uint(c), Argument::Uint(d)];
    match TIME.call(c"SetTimeinfo", &arguments)?.first() {
        Some(Argument::Int(0)) => Ok(()),
        other => Err(format!("SetTimeinfo gave {other:?}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_into_seconds_and_microseconds() {
        assert_eq!(split(1_800_000_000.25), (1_800_000_000, 250_000));
        assert_eq!(split(7.0000004), (7, 0));
    }
}
