//! A request that the user must confirm, because the service cannot know if a key press or the app itself sent it.
//! The dialog of this package shows the question. An installation asks through its own worker.
use crate::installer::{Launch, next_job};
use std::path::Path;
use std::time::{Duration, Instant};
use tizenforge_app::{AppControl, Application, LaunchId, messages::RemotePort};
use tizenforge_packages::ApplicationManager;
use tizenforge_system_install::{Record, answer_of};
use tizenforge_system_protocol::{Action, Phase, SystemOption};

/// Without an answer the request ends as if the user refused.
const WAIT: Duration = Duration::from_secs(60);
/// The dialog must run after this time.
const OPEN: Duration = Duration::from_secs(10);

/// What the user decides about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// This app becomes the Home app.
    Home(String),
    /// The service turns this option on or off.
    Option(SystemOption, bool),
    /// This service starts at boot or not. The texts are its ID and its label.
    Service(String, String, bool),
}

pub struct Asking {
    pub id: u64,
    pub question: Question,
    pub remote: RemotePort,
    record: Record,
    dialog: Launch,
    since: Instant,
}

fn dialog_id(app: &Application) -> String {
    format!("{}.confirm", app.package_id())
}

impl Asking {
    pub fn new(app: &Application, dir: &Path, (id, question): (u64, Question), remote: RemotePort) -> Result<Self, &'static str> {
        let last = Record::read(dir);
        if !last.phase.is_final() {
            return Err("busy");
        }
        let mut record = Record::create(dir, next_job(last.job)).map_err(|e| {
            log::warn!("system: cannot write the question: {e}");
            "unavailable"
        })?;
        record.describe(|state| {
            state.caller = remote.application_id.clone();
            (state.action, state.package) = match &question {
                Question::Home(target) => (Action::Home, target.clone()),
                Question::Option(option, true) => (Action::TurnOn, option.name().into()),
                Question::Option(option, false) => (Action::TurnOff, option.name().into()),
                Question::Service(id, _, true) => (Action::TurnOn, id.clone()),
                Question::Service(id, _, false) => (Action::TurnOff, id.clone()),
            };
            if let Question::Service(_, label, _) = &question {
                state.label = label.clone();
            }
        });
        record.phase(Phase::Confirming);
        Ok(Self { id, question, remote, record, dialog: Launch::new(AppControl::new(dialog_id(app))), since: Instant::now() })
    }

    /// `None` while the user did not decide.
    pub fn decision(&mut self, app: &Application, dir: &Path) -> Option<bool> {
        if let Some(yes) = answer_of(dir, self.record.state().job) {
            return Some(yes);
        }
        if let Err(e) = self.dialog.send(app) {
            log::warn!("system: no dialog for the question: {e}");
            return Some(false);
        }
        let open = || ApplicationManager::is_running(&dialog_id(app)).unwrap_or(true);
        let late = self.since.elapsed();
        (late > WAIT || (late > OPEN && !open())).then_some(false)
    }

    /// Tizen refused a launch. Returns false when it was the dialog and it is too late for another one.
    pub fn launch_failed(&mut self, launch: LaunchId) -> bool {
        !self.dialog.is(launch) || self.dialog.again()
    }

    /// Closes the dialog and lets the next job start.
    pub fn close(&mut self, yes: bool) {
        if yes {
            self.record.phase(Phase::Done);
        } else {
            self.record.fail("cancelled", "the user refused");
        }
    }
}

/// A question of an earlier instance of the service has no caller that waits.
pub fn clear(dir: &Path) {
    let last = Record::read(dir);
    if !last.action.is_installation() && !last.phase.is_final() {
        Record::resume(dir, last.job).fail("unavailable", "the service started again");
    }
}
