//! Tells when a service ends. AMD on the S90C gives no event for this, but the kernel does with a pidfd.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;
use tizenforge_app::{Application, Event, Source};

struct Process {
    fd: OwnedFd,
    ended: bool,
}

impl Process {
    fn open(pid: u32) -> io::Result<Process> {
        // SAFETY: pidfd_open takes two numbers and has no preconditions.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new and nothing else owns it.
        Ok(Process { fd: unsafe { OwnedFd::from_raw_fd(fd as _) }, ended: false })
    }
}

impl Source for Process {
    fn prepare(&mut self) -> tizenforge_app::Result<Option<Duration>> {
        Ok(None)
    }

    /// The descriptor is readable when the process ended.
    fn dispatch(&mut self, readable: bool, _: &mut Vec<Event>) -> tizenforge_app::Result<()> {
        self.ended |= readable;
        Ok(())
    }
}

#[derive(Default)]
pub struct Ended {
    processes: HashMap<String, Rc<RefCell<Process>>>,
}

impl Ended {
    pub fn watches(&self, id: &str) -> bool {
        self.processes.contains_key(id)
    }

    /// `Application::wait` then also ends when this process ends.
    pub fn watch(&mut self, app: &Application, id: &str, pid: u32) -> Result<(), Box<dyn std::error::Error>> {
        let process = Rc::new(RefCell::new(Process::open(pid)?));
        let source: Weak<RefCell<dyn Source>> = Rc::downgrade(&(process.clone() as Rc<RefCell<dyn Source>>));
        app.add_source(process.borrow().fd.as_fd(), source)?;
        self.processes.insert(id.into(), process);
        Ok(())
    }

    /// The services whose process ended since the last call.
    pub fn take(&mut self) -> Vec<String> {
        self.processes.extract_if(|_, process| process.borrow().ended).map(|(id, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn the_descriptor_is_readable_after_the_end() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let process = Process::open(child.id()).unwrap();
        let readable = |wait| {
            let mut poll = libc::pollfd { fd: process.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: the pointer describes one entry.
            unsafe { libc::poll(&mut poll, 1, wait) == 1 }
        };
        assert!(!readable(0));
        child.kill().unwrap();
        assert!(readable(5000));
        child.wait().unwrap();
        assert!(Process::open(child.id()).is_err());
    }
}
