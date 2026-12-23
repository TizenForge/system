//! The files between the owner service and the Home key worker.
use crate::files::write_atomic;
use std::path::Path;
use std::time::Duration;

/// With this file in the data folder of the owner service, the worker gives the remote controls back.
pub const OFF: &str = "keys-off";
/// The Home key service writes the uptime to this file before it ends the Home app.
const ESCAPE: &str = "home-escape";
/// The TV reports the end of an app in less time than this.
const ESCAPE_TIME: Duration = Duration::from_secs(15);

/// The next end of the Home app comes from a long press of Home and not from a crash.
pub fn set_escape(dir: &Path, uptime: Duration) {
    if let Err(e) = write_atomic(&dir.join(ESCAPE), &uptime.as_secs().to_string()) {
        log::warn!("system: cannot save the long press of Home: {e}");
    }
}

/// Gives true once after `set_escape`.
pub fn take_escape(dir: &Path, uptime: Duration) -> bool {
    let path = dir.join(ESCAPE);
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    if let Err(e) = std::fs::remove_file(&path) {
        log::warn!("system: cannot remove {}: {e}", path.display());
    }
    // After a reboot the uptime is smaller than in the file.
    let since = text.trim().parse().ok().and_then(|at| uptime.checked_sub(Duration::from_secs(at)));
    since.is_some_and(|since| since < ESCAPE_TIME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_press_excuses_one_end() {
        let dir = std::env::temp_dir().join(format!("tf-escape-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let at = Duration::from_secs;
        assert!(!take_escape(&dir, at(100)));
        set_escape(&dir, at(100));
        assert!(take_escape(&dir, at(101)));
        assert!(!take_escape(&dir, at(102)), "only one end");
        set_escape(&dir, at(100));
        assert!(!take_escape(&dir, at(200)), "an old press");
        set_escape(&dir, at(100));
        assert!(!take_escape(&dir, at(20)), "a press before a reboot");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
