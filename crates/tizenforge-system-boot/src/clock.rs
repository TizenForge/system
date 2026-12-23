//! The error of the hardware clock. Only root can set that clock, so without root the owner service saves its error, and
//! Startup corrects the time with it.
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CLOCK_FILE: &str = "clock-error";
/// Each user can read the hardware clock here, in whole seconds.
const RTC_SECONDS: &str = "/sys/class/rtc/rtc0/since_epoch";

/// 2026-01-01. TizenForge did not exist earlier, so an earlier time is wrong.
const OLDEST: f64 = 1_767_225_600.0;
/// The kernel and the C library of the TV count seconds in 32 bits.
const NEWEST: f64 = i32::MAX as f64;

/// A smaller change of the error is not saved.
const CHANGE: f64 = 30.0;
/// The time of an older comparison is saved again, for a hardware clock that loses its time.
const AGE: f64 = 7.0 * 24.0 * 3600.0;

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64())
}

pub fn plausible(time: f64) -> bool {
    (OLDEST..NEWEST).contains(&time)
}

/// The hardware clock in seconds since 1970.
pub fn hardware() -> Option<f64> {
    std::fs::read_to_string(RTC_SECONDS).ok()?.trim().parse().ok()
}

/// One comparison of the hardware clock with a time server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correction {
    /// The hardware clock minus the correct time, in seconds.
    pub error: f64,
    /// The correct time of the comparison.
    pub at: f64,
}

impl Correction {
    pub fn new(hardware: f64, correct: f64) -> Self {
        // The hardware clock has whole seconds, so on average it shows half a second less than its time.
        Self { error: hardware + 0.5 - correct, at: correct }
    }

    /// True when this comparison is worth a write. HTTPS works with an error of some minutes, and each write wears the
    /// flash memory.
    pub fn replaces(self, saved: Option<Self>) -> bool {
        saved.is_none_or(|saved| (self.error - saved.error).abs() >= CHANGE || (self.at - saved.at).abs() >= AGE)
    }

    pub fn load(dir: &Path) -> Option<Self> {
        Self::from_text(&std::fs::read_to_string(dir.join(CLOCK_FILE)).ok()?)
    }

    pub fn to_text(self) -> String {
        format!("{:.3} {:.3}\n", self.error, self.at)
    }

    fn from_text(text: &str) -> Option<Self> {
        let (error, at) = text.trim().split_once(' ')?;
        let (error, at) = (error.parse::<f64>().ok()?, at.parse().ok()?);
        (error.is_finite() && plausible(at)).then_some(Self { error, at })
    }
}

/// The best time without a network. The time never goes back before the last comparison, so a hardware clock that lost
/// its time gives that time.
pub fn estimate(hardware: Option<f64>, saved: Option<Correction>) -> Option<f64> {
    let time = match (hardware, saved) {
        (Some(hardware), Some(saved)) => (hardware + 0.5 - saved.error).max(saved.at),
        (Some(hardware), None) => hardware,
        (None, saved) => saved?.at,
    };
    plausible(time).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: f64 = 1_800_000_000.0;

    #[test]
    fn a_saved_error_corrects_the_hardware_clock() {
        let near = |time: Option<f64>, wanted: f64| assert!((time.unwrap() - wanted).abs() < 1.0, "{time:?}");
        assert_eq!(estimate(Some(AT), None), Some(AT));
        for error in [-90.0, 0.0, 20.0] {
            let saved = Correction::new(AT + error, AT);
            near(estimate(Some(AT + error + 3600.0), Some(saved)), AT + 3600.0);
        }
        // This hardware clock counts from 2000 and never had a correct time.
        let saved = Correction::new(946_684_800.0, AT);
        near(estimate(Some(946_684_800.0 + 3600.0), Some(saved)), AT + 3600.0);
    }

    #[test]
    fn a_hardware_clock_without_its_time_gives_the_last_time() {
        let saved = Correction::new(AT + 20.0, AT);
        assert_eq!(estimate(Some(0.0), Some(saved)), Some(AT));
        assert_eq!(estimate(None, Some(saved)), Some(AT));
        assert_eq!(estimate(Some(0.0), None), None);
        assert_eq!(estimate(None, None), None);
        assert_eq!(estimate(Some(f64::from(i32::MAX)), None), None);
    }

    #[test]
    fn a_small_change_is_not_written() {
        let saved = Correction { error: 20.0, at: AT };
        let replaces = |error, days: f64| Correction { error, at: AT + days * 86_400.0 }.replaces(Some(saved));
        assert!(saved.replaces(None));
        assert!(!replaces(49.0, 6.0));
        assert!(replaces(50.0, 0.0) && replaces(-10.0, 0.0));
        assert!(replaces(20.0, 7.0));
    }

    #[test]
    fn a_damaged_file_does_not_count() {
        let saved = Correction { error: -1.25, at: AT };
        assert_eq!(Correction::from_text(&saved.to_text()), Some(saved));
        for text in ["", "1", "a b", "1 2", "nan 1800000000", "inf 1800000000", "1 nan"] {
            assert_eq!(Correction::from_text(text), None, "{text}");
        }
    }
}
