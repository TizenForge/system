//! A copy of sysfs for the tests.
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
