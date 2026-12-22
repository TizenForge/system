//! The state of the job as a file. The owner service reads it, because a root app cannot use a trusted port.
use crate::Cancelled;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tizenforge_system_protocol::{Action, Install, Phase};

const FILE: &str = "install";
const CANCEL: &str = "install.cancel";
const ANSWER: &str = "install.answer";
/// After this time without an answer the job ends as if the user refused.
const CONFIRM: Duration = Duration::from_secs(120);
/// The icon of the app that the user decides about.
const PICTURE: &str = "install.png";
const PENDING: &str = ".install.pending";
const LABEL: &std::ffi::CStr = c"security.SMACK64";

pub struct Record {
    folder: PathBuf,
    state: Install,
}

/// Asks the worker to stop this job.
pub fn cancel(folder: &Path, job: u64) -> io::Result<()> {
    fs::write(folder.join(CANCEL), job.to_string())
}

/// Writes the decision of the user. The first answer for a job counts.
pub fn answer(folder: &Path, job: u64, yes: bool) -> io::Result<()> {
    let path = folder.join(ANSWER);
    if answer_of(folder, job).is_some() {
        return Ok(());
    }
    fs::write(path, format!("{job} {yes}"))
}

/// The icon for the question. The file does not exist when the app has no picture.
pub fn picture(folder: &Path) -> PathBuf {
    folder.join(PICTURE)
}

/// The decision of the user for this job.
pub fn answer_of(folder: &Path, job: u64) -> Option<bool> {
    let text = fs::read_to_string(folder.join(ANSWER)).ok()?;
    let (number, yes) = text.split_once(' ')?;
    (number == job.to_string()).then(|| yes.parse().ok())?
}

impl Record {
    /// Starts the record of a new job.
    pub fn create(folder: &Path, job: u64) -> io::Result<Self> {
        let _ = fs::remove_file(folder.join(CANCEL));
        let _ = fs::remove_file(folder.join(ANSWER));
        let _ = fs::remove_file(picture(folder));
        let record = Self::resume(folder, job);
        record.write()?;
        Ok(record)
    }

    /// Continues the record that the owner service created.
    pub fn resume(folder: &Path, job: u64) -> Self {
        Self { folder: folder.into(), state: Install::new(job, Phase::Queued) }
    }

    /// The present job, or the last one.
    pub fn read(folder: &Path) -> Install {
        fs::read_to_string(folder.join(FILE))
            .ok()
            .and_then(|text| Install::from_text(&text))
            .unwrap_or_else(|| Install::new(0, Phase::Idle))
    }

    pub fn state(&self) -> &Install {
        &self.state
    }

    pub fn phase(&mut self, phase: Phase) {
        self.state.phase = phase;
        self.state.percent = 0;
        self.save();
    }

    pub fn percent(&mut self, percent: u8) {
        if self.state.percent != percent {
            self.state.percent = percent;
            self.save();
        }
    }

    /// The next write has the changes.
    pub fn describe(&mut self, change: impl FnOnce(&mut Install)) {
        change(&mut self.state);
    }

    /// Gives the question an icon. The question also works without it.
    pub fn picture(&self, png: &[u8]) {
        if let Err(e) = self.replace(PICTURE, png) {
            log::warn!("install: no icon for the question: {e}");
        }
    }

    pub fn no_picture(&self) {
        let _ = fs::remove_file(picture(&self.folder));
    }

    /// Waits for the decision of the user. A refusal is the same error as a cancel.
    pub fn confirm(&mut self, action: Action) -> io::Result<()> {
        self.state.action = action;
        self.phase(Phase::Confirming);
        let end = Instant::now() + CONFIRM;
        while Instant::now() < end {
            self.check()?;
            match answer_of(&self.folder, self.state.job) {
                Some(true) => return Ok(()),
                Some(false) => break,
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        Err(io::Error::other(Cancelled))
    }

    pub fn fail(&mut self, code: &str, detail: &str) {
        self.state.fail(code, detail);
        self.save();
    }

    /// An error after a cancel of this job.
    pub fn check(&self) -> io::Result<()> {
        match fs::read_to_string(self.folder.join(CANCEL)) {
            Ok(job) if job == self.state.job.to_string() => Err(io::Error::other(Cancelled)),
            _ => Ok(()),
        }
    }

    fn save(&self) {
        if let Err(e) = self.write() {
            log::warn!("install: cannot write the state: {e}");
        }
    }

    fn write(&self) -> io::Result<()> {
        self.replace(FILE, self.state.to_text().as_bytes())
    }

    fn replace(&self, name: &str, data: &[u8]) -> io::Result<()> {
        let pending = self.folder.join(PENDING);
        let _ = fs::remove_file(&pending);
        // create_new does not follow a symbolic link, which matters for the root worker.
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&pending)?;
        file.write_all(data)?;
        copy_label(&self.folder, &pending)?;
        fs::rename(pending, self.folder.join(name))
    }
}

/// Smack gives a file the label of the root worker, which the owner service cannot replace. The folder has the right one.
pub fn copy_label(from: &Path, to: &Path) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    let text = |path: &Path| CString::new(path.as_os_str().as_encoded_bytes());
    let (from, to) = (text(from)?, text(to)?);
    let mut label = [0u8; 256];
    // SAFETY: The strings end with a null byte, and the length is the length of the buffer.
    let size = unsafe { libc::lgetxattr(from.as_ptr(), LABEL.as_ptr(), label.as_mut_ptr().cast(), label.len()) };
    let Ok(size) = usize::try_from(size) else {
        let e = io::Error::last_os_error();
        // A computer without Smack has no labels.
        return if matches!(e.raw_os_error(), Some(libc::ENODATA | libc::EOPNOTSUPP)) { Ok(()) } else { Err(e) };
    };
    // SAFETY: As above, and the kernel wrote `size` bytes to the buffer.
    if unsafe { libc::lsetxattr(to.as_ptr(), LABEL.as_ptr(), label.as_ptr().cast(), size, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
