//! Finds a Home app that cannot stay open. Tizen reports only the end of an app, not its reason.
use crate::files::write_atomic;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const LIMIT: u32 = 3;
/// A Home app that ran this long is usable, so its end does not count.
const STABLE: Duration = Duration::from_secs(60);
const FILE: &str = "home-fallback";
/// The Home app that is no launcher.
const PLAIN: &str = "home-plain";
/// The Home key service writes the uptime to this file before it ends the Home app.
const ESCAPE: &str = "home-escape";
/// The TV reports the end of an app in less time than this.
const ESCAPE_TIME: Duration = Duration::from_secs(15);

/// Another tool that ends the app to start it again needs less time than this.
const SETTLE: Duration = Duration::from_secs(3);

/// The time of the installation of an app. An update ends the app without a crash, and it changes this time.
pub type Version = Option<SystemTime>;

#[derive(Default)]
pub struct HomeWatch {
    /// The runs in a row that ended before `STABLE`.
    quick: u32,
    started: Option<Instant>,
    version: Version,
    /// The time of the check after an end, and true after a run that ended before `STABLE`.
    check: Option<(Instant, bool)>,
}

/// What to do after an end of the Home app.
#[derive(Debug, PartialEq)]
pub enum Step {
    Reopen,
    FallBack,
}

impl HomeWatch {
    pub fn launched(&mut self, now: Instant) {
        self.started = Some(now);
    }

    pub fn ended(&mut self, now: Instant) {
        let quick = self.started.is_some_and(|at| now.saturating_duration_since(at) < STABLE);
        self.check.get_or_insert((now + SETTLE, quick));
    }

    /// The time of the next call of `step`.
    pub fn due(&self) -> Option<Instant> {
        self.check.map(|(at, _)| at)
    }

    /// Tizen can end the Home app before the service starts the watch.
    /// Counts that as a quick end, so a Home app that crashes at every boot also reaches Samsung Home.
    pub fn start(&mut self, now: Instant, version: Version, on: bool, running: impl FnOnce() -> bool) -> Option<Step> {
        if !on || running() {
            return None;
        }
        Some(self.count(now, version, true))
    }

    /// Counts an end only when the app does not run again after a short time.
    pub fn step(&mut self, now: Instant, version: Version, running: impl FnOnce() -> bool) -> Option<Step> {
        let (_, quick) = self.check.take_if(|(at, _)| *at <= now)?;
        if running() {
            return None;
        }
        Some(self.count(now, version, quick))
    }

    fn count(&mut self, now: Instant, version: Version, quick: bool) -> Step {
        if !quick || self.version != version {
            self.quick = 0;
        }
        self.version = version;
        self.quick += u32::from(quick);
        // The service opens the app now, and the TV can refuse the watch of the launches.
        self.started = Some(now);
        if self.quick < LIMIT { Step::Reopen } else { Step::FallBack }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The last change to Samsung Home was a fallback, not a choice of the user.
pub fn fell_back(dir: &Path) -> bool {
    dir.join(FILE).exists()
}

pub fn set_fell_back(dir: &Path, value: bool) {
    let path = dir.join(FILE);
    let result = match value {
        true => write_atomic(&path, ""),
        false if path.exists() => std::fs::remove_file(&path),
        false => Ok(()),
    };
    if let Err(e) = result {
        log::warn!("system: cannot save the fallback notice: {e}");
    }
}

/// True for a Home app that the user can leave, for example a player.
pub fn is_plain(dir: &Path, id: &str) -> bool {
    std::fs::read_to_string(dir.join(PLAIN)).is_ok_and(|plain| plain.trim() == id)
}

pub fn set_plain(dir: &Path, id: Option<&str>) {
    if let Err(e) = write_atomic(&dir.join(PLAIN), id.unwrap_or_default()) {
        log::warn!("system: cannot save the kind of the Home app: {e}");
    }
}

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

    fn end(watch: &mut HomeWatch, at: Instant, version: u64) -> Option<Step> {
        let version = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(version));
        watch.ended(at);
        assert_eq!(watch.step(at + SETTLE / 2, version, || false), None, "too early");
        watch.step(at + SETTLE, version, || false)
    }

    #[test]
    fn three_quick_ends_in_a_row_select_samsung_home() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = HomeWatch::default();
        assert_eq!(end(&mut watch, at(0), 1), Some(Step::Reopen), "a run from before the watch");
        assert_eq!(end(&mut watch, at(10), 1), Some(Step::Reopen));
        assert_eq!(end(&mut watch, at(20), 1), Some(Step::Reopen));
        assert_eq!(end(&mut watch, at(90), 1), Some(Step::Reopen), "a long run ends the row");
        assert_eq!(end(&mut watch, at(100), 1), Some(Step::Reopen));
        watch.ended(at(105));
        assert_eq!(watch.step(at(108), None, || true), None, "another tool restarted the app");
        assert_eq!(end(&mut watch, at(110), 1), Some(Step::Reopen));
        assert_eq!(end(&mut watch, at(120), 1), Some(Step::FallBack));

        watch.ended(at(130));
        watch.reset();
        assert_eq!(watch.due(), None);
    }

    #[test]
    fn a_home_app_that_opens_later_gets_its_own_time() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = HomeWatch::default();
        // Another app was in front for an hour, so the Home app opened after it.
        for hour in 0..4 {
            watch.launched(at(hour * 3600));
            assert_eq!(end(&mut watch, at(hour * 3600 + 5), 1), Some(if hour < 2 { Step::Reopen } else { Step::FallBack }));
        }
    }

    #[test]
    fn updates_do_not_select_samsung_home() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = HomeWatch::default();
        watch.launched(at(0));
        // The TV can finish the installation before or after the check.
        for (seconds, version) in [(10, 0), (20, 2), (30, 2), (40, 4)] {
            assert_eq!(end(&mut watch, at(seconds), version), Some(Step::Reopen));
        }
        assert_eq!(end(&mut watch, at(50), 4), Some(Step::Reopen));
        assert_eq!(end(&mut watch, at(60), 4), Some(Step::FallBack), "a crash of the new version");
    }

    #[test]
    fn a_home_app_gone_before_the_start_counts_and_reaches_samsung() {
        let start = Instant::now();
        let version = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
        let mut watch = HomeWatch::default();
        assert_eq!(watch.start(start, version, false, || false), None, "screen off");
        assert_eq!(watch.start(start, version, true, || true), None, "the app runs");
        assert_eq!(watch.start(start, version, true, || false), Some(Step::Reopen));
        assert_eq!(end(&mut watch, start + Duration::from_secs(10), 1), Some(Step::Reopen));
        assert_eq!(end(&mut watch, start + Duration::from_secs(20), 1), Some(Step::FallBack), "the start end is the first");
    }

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

    #[test]
    fn only_the_named_app_is_plain() {
        let dir = std::env::temp_dir().join(format!("tf-plain-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert!(!is_plain(&dir, "org.example.player"));
        set_plain(&dir, Some("org.example.player"));
        assert!(is_plain(&dir, "org.example.player"));
        assert!(!is_plain(&dir, "org.example.launcher"));
        set_plain(&dir, None);
        assert!(!is_plain(&dir, "org.example.player"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_notice_stays_until_it_is_cleared() {
        let dir = std::env::temp_dir().join(format!("tf-watch-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        set_fell_back(&dir, false);
        assert!(!fell_back(&dir));
        set_fell_back(&dir, true);
        assert!(fell_back(&dir));
        set_fell_back(&dir, false);
        assert!(!fell_back(&dir));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
