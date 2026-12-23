//! Finds the USB pads without a driver. It only reads sysfs, and each user can read these files. It adapts a plugin of
//! vetro-plugins under the MIT license, see `LICENSE-vetro-plugins` of `tizenforge-system-root`.
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const SYS: &str = "/sys";
pub const DEVICES: &str = "bus/usb/devices";
/// The class, the subclass and the protocol of a pad interface: Xbox 360, Xbox 360 wireless and Xbox One.
const PADS: [&str; 3] = ["ff5d01", "ff5d81", "ff47d0"];

/// The name and the device number of a pad, for example `5-1.2` and `7`.
pub type Pad = (String, String);

/// The pads that have no driver.
pub fn without_driver(sys: &Path) -> Vec<Pad> {
    let devices = sys.join(DEVICES);
    names(&devices)
        .into_iter()
        .filter(|name| !name.contains(':') && has_driver(&devices, name) == Some(false))
        .filter_map(|name| text(&devices.join(&name).join("devnum")).map(|number| (name, number)))
        .collect()
}

/// `None` for a device that is not a pad. An Xbox One pad has three pad interfaces, and xpad takes only the first.
pub fn has_driver(devices: &Path, name: &str) -> Option<bool> {
    let interfaces = names(devices).into_iter().filter(|interface| interface.contains(':') && device(interface) == name);
    let pads = interfaces.map(|interface| devices.join(interface)).filter(|folder| is_pad(folder));
    pads.map(|folder| driver(&folder).is_some()).reduce(|one, other| one || other)
}

pub fn is_pad(interface: &Path) -> bool {
    let part = |name| text(&interface.join(name)).unwrap_or_default();
    let kind = part("bInterfaceClass") + &part("bInterfaceSubClass") + &part("bInterfaceProtocol");
    PADS.contains(&kind.as_str())
}

/// The device of an interface, for example `5-1.2` of `5-1.2:1.0`.
pub fn device(interface: &str) -> &str {
    interface.split(':').next().unwrap_or(interface)
}

/// The scans of a pad that start the worker. udev can still be at work on a device in the first scan, and a worker that
/// is about to end can miss the first start.
const TRIES: [u32; 2] = [2, 10];

/// The part in the owner service.
#[derive(Default)]
pub struct Watch {
    /// The scans of each pad. The device number changes when a pad connects again.
    seen: HashMap<Pad, u32>,
}

impl Watch {
    pub fn needs_worker(&mut self, sys: &Path) -> bool {
        let found: HashSet<Pad> = without_driver(sys).into_iter().collect();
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

/// The text of a sysfs file without the line end.
pub fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

/// The name of the driver of a device folder in sysfs.
pub fn driver(device: &Path) -> Option<String> {
    Some(std::fs::read_link(device.join("driver")).ok()?.file_name()?.to_string_lossy().into_owned())
}

/// The names in a folder, in order. A missing folder is empty.
pub fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usb_fake::Sys;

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

    #[test]
    fn finds_only_pads_without_a_driver() {
        let sys = Sys::new("find");
        sys.pad();
        sys.usb_interface("5-1:1.3", ["ff", "5d", "01"]);
        sys.usb_interface("5-2:1.0", ["03", "01", "01"]);
        sys.file(&format!("{DEVICES}/5-2/devnum"), "9\n");
        assert_eq!(without_driver(&sys.0), [("5-1".to_string(), "7".to_string())]);
        sys.link(&format!("{DEVICES}/5-1:1.0/driver"), "bus/usb/drivers/xpad");
        assert!(without_driver(&sys.0).is_empty());
    }
}
