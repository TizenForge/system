//! Drivers for USB devices that the TV does not use by itself: gamepads that `xpad` does not know. It adapts a plugin of
//! vetro-plugins under the MIT license, see `LICENSE-vetro-plugins`.
mod pads;

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tizenforge_app::{Application, Event};

pub const SYS: &str = "/sys";
const SCAN: Duration = Duration::from_secs(2);
/// The scans of a pad that start the worker. udev can still be at work on a device in the first scan, and a worker that
/// is about to end can miss the first start.
const TRIES: [u32; 2] = [2, 10];

/// The part in the owner service. It only reads sysfs, and each user can read these files.
#[derive(Default)]
pub struct Watch {
    /// The scans of each pad. The device number changes when a pad connects again.
    seen: HashMap<pads::Pad, u32>,
}

impl Watch {
    pub fn needs_worker(&mut self, sys: &Path) -> bool {
        let found: HashSet<pads::Pad> = pads::without_driver(sys).into_iter().collect();
        self.seen.retain(|pad, _| found.contains(pad));
        let mut start = false;
        for pad in found {
            let scans = self.seen.entry(pad).or_default();
            *scans = scans.saturating_add(1);
            start |= TRIES.contains(scans);
        }
        start
    }
}

/// The USB interfaces that this process can read. Zero shows that it has no access to sysfs.
pub fn readable(sys: &Path) -> usize {
    let devices = sys.join("bus/usb/devices");
    names(&devices).iter().filter(|name| text(&devices.join(name).join("bInterfaceClass")).is_some()).count()
}

/// The root worker. It ends when no device needs it.
pub fn run(app: &Application) -> Result<(), Box<dyn std::error::Error>> {
    let sys = Path::new(SYS);
    let mut tried = HashSet::new();
    log::info!("system-usb: ready");
    while !app.stopped() {
        let mut busy = false;
        for pad in pads::without_driver(sys) {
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

/// The text of a sysfs file without the line end.
fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

/// The name of the driver of a device folder in sysfs.
fn driver(device: &Path) -> Option<String> {
    Some(std::fs::read_link(device.join("driver")).ok()?.file_name()?.to_string_lossy().into_owned())
}

/// The names in a folder, in order. A missing folder is empty.
fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn command(program: &str, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new(program).args(arguments).output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!("{program} {}: {} {}", arguments.join(" "), output.status, error.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::fake::Sys;
    use super::*;

    fn starts(watch: &mut Watch, sys: &Sys) -> Vec<usize> {
        (1..=20).filter(|_| watch.needs_worker(&sys.0)).collect()
    }

    #[test]
    fn a_pad_starts_the_worker_two_times() {
        let sys = Sys::new("watch-pad");
        let mut watch = Watch::default();
        assert!(starts(&mut watch, &sys).is_empty());
        sys.pad();
        assert_eq!(starts(&mut watch, &sys), [2, 10]);
        assert!(starts(&mut watch, &sys).is_empty(), "a pad that xpad refuses");
        sys.file("bus/usb/devices/5-1/devnum", "8\n");
        assert_eq!(starts(&mut watch, &sys), [2, 10], "the pad connected again");
    }
}

#[cfg(test)]
mod fake {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    /// A folder that looks like sysfs.
    pub struct Sys(pub PathBuf);

    impl Sys {
        pub fn new(name: &str) -> Sys {
            let root = std::env::temp_dir().join(format!("tf-usb-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Sys(root)
        }

        pub fn file(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        pub fn link(&self, path: &str, target: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::create_dir_all(self.0.join(target)).unwrap();
            symlink(self.0.join(target), path).unwrap();
        }

        /// A pad without a driver, with a chat interface and a headset interface.
        pub fn pad(&self) {
            for (file, value) in [("idVendor", "3537"), ("idProduct", "1040"), ("devnum", "7")] {
                self.file(&format!("bus/usb/devices/5-1/{file}"), &format!("{value}\n"));
            }
            self.usb_interface("5-1:1.0", ["ff", "5d", "01"]);
            self.usb_interface("5-1:1.1", ["ff", "5d", "03"]);
            self.usb_interface("5-1:1.2", ["03", "00", "00"]);
        }

        pub fn usb_interface(&self, name: &str, kind: [&str; 3]) {
            for (file, value) in ["bInterfaceClass", "bInterfaceSubClass", "bInterfaceProtocol"].iter().zip(kind) {
                self.file(&format!("bus/usb/devices/{name}/{file}"), &format!("{value}\n"));
            }
        }

        pub fn read(&self, path: impl AsRef<Path>) -> String {
            fs::read_to_string(self.0.join(path)).unwrap_or_default()
        }
    }

    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
