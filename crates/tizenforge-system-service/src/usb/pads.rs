//! Gives the Xbox driver `xpad` the gamepads that it does not know. The table of `xpad` has a fixed list of makers, so a
//! newer pad in XInput mode gets no driver. The interface numbers show that a device is such a pad, so the service needs
//! no list of IDs.
use super::{command, driver, names, text};
use std::fs;
use std::io;
use std::path::Path;

const DEVICES: &str = "bus/usb/devices";
const XPAD: &str = "bus/usb/drivers/xpad";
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
fn has_driver(devices: &Path, name: &str) -> Option<bool> {
    let interfaces = names(devices).into_iter().filter(|interface| interface.contains(':') && device(interface) == name);
    let pads = interfaces.map(|interface| devices.join(interface)).filter(|folder| is_pad(folder));
    pads.map(|folder| driver(&folder).is_some()).reduce(|one, other| one || other)
}

fn is_pad(interface: &Path) -> bool {
    let part = |name| text(&interface.join(name)).unwrap_or_default();
    let kind = part("bInterfaceClass") + &part("bInterfaceSubClass") + &part("bInterfaceProtocol");
    PADS.contains(&kind.as_str())
}

/// The device of an interface, for example `5-1.2` of `5-1.2:1.0`.
fn device(interface: &str) -> &str {
    interface.split(':').next().unwrap_or(interface)
}

pub fn give(sys: &Path, (device, _): &Pad) {
    match register(sys, device) {
        Ok(id) => log::info!("system-usb: gave the pad {id} at {device} to xpad"),
        Err(e) => log::warn!("system-usb: xpad did not take the pad at {device}: {e}"),
    }
}

fn register(sys: &Path, device: &str) -> io::Result<String> {
    let (devices, xpad) = (sys.join(DEVICES), sys.join(XPAD));
    let id = |name| text(&devices.join(device).join(name)).ok_or(io::ErrorKind::NotFound);
    let id = format!("{} {}", id("idVendor")?, id("idProduct")?);
    if !xpad.exists() {
        command("/usr/sbin/modprobe", &["xpad"])?;
    }
    if fs::read_to_string(xpad.join("new_id"))?.lines().any(|line| line.starts_with(&id)) {
        return Err(io::Error::other(format!("the driver already has the ID {id}")));
    }
    // The write returns after the driver has tried each interface of class ff.
    fs::write(xpad.join("new_id"), format!("{id} ff"))?;
    // xpad also takes the other interfaces of the device, and each one is a second pad that never moves.
    for name in names(&xpad).iter().filter(|name| self::device(name) == device && name.contains(':')) {
        if !is_pad(&devices.join(name))
            && let Err(e) = fs::write(xpad.join("unbind"), name)
        {
            log::warn!("system-usb: xpad keeps {name}: {e}");
        }
    }
    // The pad keeps its driver without the ID, so nothing stays in the driver after a removal of the package.
    fs::write(xpad.join("remove_id"), &id)?;
    match has_driver(&devices, device) {
        Some(true) => Ok(id),
        _ => Err(io::Error::other(format!("the ID {id} gave no driver"))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::Sys;
    use super::*;

    fn pad(name: &str) -> Sys {
        let sys = Sys::new(name);
        sys.pad();
        sys.file(&format!("{XPAD}/new_id"), "");
        sys
    }

    #[test]
    fn finds_only_pads_without_a_driver() {
        let sys = pad("find");
        sys.usb_interface("5-1:1.3", ["ff", "5d", "01"]);
        sys.usb_interface("5-2:1.0", ["03", "01", "01"]);
        sys.file(&format!("{DEVICES}/5-2/devnum"), "9\n");
        assert_eq!(without_driver(&sys.0), [("5-1".to_string(), "7".to_string())]);
        sys.link(&format!("{DEVICES}/5-1:1.0/driver"), XPAD);
        assert!(without_driver(&sys.0).is_empty());
    }

    #[test]
    fn keeps_the_id_of_another_tool() {
        let sys = pad("other");
        sys.file(&format!("{XPAD}/new_id"), "3537 1040 ff\n");
        assert!(register(&sys.0, "5-1").is_err());
        assert_eq!(sys.read(format!("{XPAD}/remove_id")), "");
    }

    #[test]
    fn leaves_no_id_and_releases_the_other_interfaces() {
        let sys = pad("strays");
        sys.link(&format!("{XPAD}/5-1:1.1"), &format!("{DEVICES}/5-1:1.1"));
        sys.link(&format!("{DEVICES}/5-1:1.0/driver"), XPAD);
        assert_eq!(register(&sys.0, "5-1").unwrap(), "3537 1040");
        assert_eq!(sys.read(format!("{XPAD}/new_id")), "3537 1040 ff");
        assert_eq!(sys.read(format!("{XPAD}/remove_id")), "3537 1040");
        assert_eq!(sys.read(format!("{XPAD}/unbind")), "5-1:1.1");
    }
}
