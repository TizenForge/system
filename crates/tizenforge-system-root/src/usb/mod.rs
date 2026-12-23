//! Drivers for USB devices that the TV does not use by itself: gamepads that `xpad` does not know. It adapts a plugin of
//! vetro-plugins under the MIT license, see `LICENSE-vetro-plugins`.
mod pads;

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tizenforge_app::{Application, Event};
use tizenforge_system_core::usb::{SYS, without_driver};

const SCAN: Duration = Duration::from_secs(2);
/// The root worker. It ends when no device needs it.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let sys = Path::new(SYS);
    let mut tried = HashSet::new();
    log::info!("system-usb: ready");
    while !app.stopped() {
        let mut busy = false;
        for pad in without_driver(sys) {
            if tried.insert(pad.clone()) {
                pads::give(sys, &pad);
                busy = true;
            }
        }
        if !busy || app.wait(SCAN)?.iter().any(|event| matches!(event, Event::Terminate)) {
            break;
        }
    }
    log::info!("system-usb: done");
    Ok(())
}

fn command(program: &str, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new(program).args(arguments).output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!("{program} {}: {} {}", arguments.join(" "), output.status, error.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
